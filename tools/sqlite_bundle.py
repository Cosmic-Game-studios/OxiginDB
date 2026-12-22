"""Export an offline, trusted SQLite snapshot into a new OxiginDB JSONL bundle."""

import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import re
import sqlite3
import tempfile


LIMIT = 16 * 1024 * 1024
SIDECARS = ("-wal", "-shm", "-journal")
TYPES = {"INTEGER": "Int", "INT": "Int", "REAL": "Real", "TEXT": "Text"}
IDENT = r"[A-Za-z_][A-Za-z_0-9]{0,254}"
# SQLite's column pragmas omit collations and CHECK constraints. Accept just
# this grammar before using SQLite metadata for names, keys and nullability.
TABLE = re.compile(
    rf"CREATE\s+TABLE\s+({IDENT})\s*\(([^()]+)\)\s*(?:STRICT)?",
    re.IGNORECASE | re.ASCII,
)
COLUMN = re.compile(
    rf"{IDENT}\s+(?:INTEGER|INT|REAL|TEXT)"
    r"(?:\s+(?:NOT\s+NULL|PRIMARY\s+KEY|COLLATE\s+BINARY))*",
    re.IGNORECASE | re.ASCII,
)


def encode(value):
    return json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()


def table_plan(db, name, ddl):
    match = TABLE.fullmatch(ddl or "")
    if not match or match[1] != name or name.lower().startswith("__oxigin_"):
        raise ValueError("Unsupported table definition. See tools/README.md.")
    if any(not COLUMN.fullmatch(c.strip()) for c in match[2].split(",")):
        raise ValueError(f"{name} has unsupported types, constraints or collations.")
    columns = []
    for _, col, kind, required, _, pk, hidden in db.execute(
        "SELECT * FROM pragma_table_xinfo(?) ORDER BY cid", (name,)
    ):
        if hidden or kind.upper() not in TYPES or not re.fullmatch(IDENT, col):
            raise ValueError(f"{name} has an unsupported column.")
        if pk and not required and kind.upper() != "INTEGER":
            raise ValueError(f"{name} has a nullable primary key.")
        columns.append(dict(name=col, ty=TYPES[kind.upper()], nullable=not (pk or required),
                            primary=bool(pk)))
    if not 1 <= len(columns) <= 4096 or sum(c["primary"] for c in columns) > 1:
        raise ValueError(f"{name} has unsupported columns or primary key.")
    indexes = []
    for _, index, unique, origin, partial in db.execute(
        "SELECT * FROM pragma_index_list(?) ORDER BY name", (name,)
    ):
        if origin == "pk":
            continue
        if partial or origin != "c" or len(indexes) >= 4096 or not re.fullmatch(IDENT, index):
            raise ValueError(f"{name} has an unsupported index.")
        keys = db.execute(
            'SELECT cid, "desc", coll FROM pragma_index_xinfo(?) WHERE "key"', (index,)
        ).fetchall()
        if (len(keys) != 1 or keys[0][0] < 0 or keys[0][1]
                or keys[0][2].upper() != "BINARY"):
            raise ValueError(f"{name} requires single-column ascending BINARY indexes.")
        indexes.append([index, columns[keys[0][0]]["name"], bool(unique)])
    return dict(name=name, columns=columns, indexes=indexes)


def cell(column, value):
    kind = column["ty"]
    if value is None and column["nullable"]:
        return "Null"
    if ((kind == "Text" and isinstance(value, str))
            or (kind == "Int" and isinstance(value, int))
            or (kind == "Real" and isinstance(value, float) and math.isfinite(value))):
        return {kind: value}
    raise ValueError(f"Value incompatible with {column['name']} ({kind}).")


def export_rows(db, out, table):
    name, columns = table["name"], table["columns"]
    prefix = b'{"table":' + encode(name) + b',"rows":['
    batch = []
    size = count = 0
    # Table names passed the restricted grammar above. No user-supplied SQL.
    for row in db.execute(f'SELECT * FROM "{name}"'):
        values = [cell(c, v) for c, v in zip(columns, row, strict=True)]
        encoded = encode(values)
        cost = len(encoded) + 32 * len(columns)
        if cost > LIMIT:
            raise ValueError(f"{name} contains a row over the bundle budget.")
        if batch and (len(batch) == 256 or size + cost > LIMIT):
            out.write(prefix + b",".join(batch) + b"]}\n")
            batch.clear()
            size = 0
        batch.append(encoded)
        size += cost
        count += 1
    if batch:
        out.write(prefix + b",".join(batch) + b"]}\n")
    return count


def stream(db, out):
    db.execute("PRAGMA query_only=ON")
    db.execute("PRAGMA trusted_schema=OFF")
    db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, LIMIT)
    if db.execute("PRAGMA encoding").fetchone()[0] != "UTF-8":
        raise ValueError("Only UTF-8 SQLite databases are supported.")
    tables = []
    for kind, name, ddl in db.execute(
        "SELECT type, name, sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY name"
    ):
        if kind == "index":
            continue
        if kind != "table" or len(tables) >= 4096:
            raise ValueError("Expected up to 4096 ordinary tables without triggers or views.")
        tables.append(table_plan(db, name, ddl))
    header = encode(dict(version=1, tables=tables))
    if not tables or len(header) + 32 > LIMIT:
        raise ValueError("Expected a non-empty schema of at most 16 MiB.")
    out.write(header + b"\n")
    counts = [export_rows(db, out, table) for table in tables]
    out.write(encode(dict(end=True, counts=counts)) + b"\n")


def offline_stamp(path):
    if any(os.path.lexists(str(path) + suffix) for suffix in SIDECARS):
        raise ValueError("Use a closed standalone SQLite backup without sidecar files.")
    stat = path.stat()
    if not path.is_file() or stat.st_size < 100:
        raise ValueError("Expected an existing standalone SQLite database.")
    return stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns


def convert(source, output):
    source = source.resolve(strict=True)
    if os.path.lexists(output):
        raise ValueError("Choose a new output file.")
    if output.resolve() in (Path(str(source) + suffix) for suffix in SIDECARS):
        raise ValueError("Output must not use a SQLite sidecar path.")
    before = offline_stamp(source)
    # Immutable mode avoids creating a journal or shared-memory file. Only a
    # closed backup is eligible. Stamps alone cannot protect a live database.
    uri = source.as_uri() + "?mode=ro&immutable=1"
    tmp = tempfile.NamedTemporaryFile(dir=output.parent, delete=False)
    try:
        with tmp, contextlib.closing(sqlite3.connect(uri, uri=True)) as db:
            stream(db, tmp)
            tmp.flush()
            os.fsync(tmp.fileno())
        if before != offline_stamp(source):
            raise ValueError("Source changed during export.")
        # Publish only a complete file and never replace a concurrent creator.
        if os.name == "nt":
            os.rename(tmp.name, output)
        else:
            os.link(tmp.name, output)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        convert(args.source, args.output)
    except ValueError as exc:
        parser.exit(1, f"Export failed. {exc}\n")
    except (OSError, sqlite3.Error):
        parser.exit(1, "Export failed. Check the SQLite backup, size limits and destination.\n")
