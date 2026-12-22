# What the Paged optimizations preserve

This document gives conditional proofs for the 0.4 changes, with links to the executable checks and the assumptions needed for each claim. It does not certify the complete engine, the compiler, the filesystem or an absolute performance optimum.

## Model and assumptions

A database version is a tuple `S = (C, R, I, A, L)`. Its catalog C contains table and index identities, column definitions and allocation counters. R maps each live pair (table root, row ID) to an encoded typed row. I contains ordered postings. A contains row counts, non-null counts and integer sums. L is the optional ordered logical change stream. The reference result of a command x is its serial SQL transition `F(x, S)` including the returned affected count. A SQL error leaves S unchanged.

Assume redb provides immutable read views, one publisher per file, atomic durable successful commits and complete successful aborts. The operating system must honor local file locks and writes. Assume an initially valid database, the shared parser, binder, type rules and row codec implement the defined OxiginDB dialect, and counters and resources remain within their supported ranges. This model excludes external modification of database bytes, undetected hardware corruption, arbitrary memory faults and untrusted replacement of a private migration directory.

## 1. Readers see a coherent committed version

[Implementation](../src/paged/read.rs) · [Reader tests](../src/paged/parallel_tests.rs)

**Claim.** Each successful ordinary read uses a version selected between request invocation and response. An explicitly pinned view uses the version selected when the view was acquired.

For a group of overlapping SQL readers, write aᵢ for the instant request i joins the admission slot, d for removal of that slot, p for the storage snapshot point and bᵢ for completion. Insertion and removal use the same mutex. A removed slot cannot admit further callers. The leader opens the transaction only after removal and publishes the initialized object once. Every reader that uses that object therefore satisfies

```text
invocationᵢ ≤ aᵢ ≤ d ≤ p ≤ bᵢ
```

A reader that reaches the bounded polling limit instead opens a new transaction during its own call. Both cases give a valid read point. The opening gate only encourages grouping. Failure to acquire it cannot authorize reuse of a previous version. The mutex is released before page I/O and SQL evaluation. Once selected, the storage transaction pins its table, rows, index roots and catalog until the last reference is released. Subsequent commits cannot mix newer rows into those reads. Explicit `read_snapshot()` extends this lifetime across queries, including multiple threads. A later call on that same object intentionally observes the older version.

**Catalog.** Let D be deserialization and B the exact catalog bytes from the selected version. Reuse requires length and byte equality with cached bytes B′. Then B = B′ implies D(B) = D(B′). No probabilistic fingerprint participates. A missed cache lock or different bytes triggers a decode. Only one decoded catalog for up to 256 KiB of input is cached per handle, outside active views. Each compiled schema is a deterministic function of the definitions and indexes, with no row payloads. Schema mutation invalidates it. DML does not change those definitions, and the executor still reads counts and rows from the pinned transaction. Borrowed prepared arguments use the same lexical ordinals and type checks as the serial filter binder.

If k overlapping queries successfully share one opening, the number of openings falls from k to 1 and the number saved is exactly k − 1. With h independent groups, including singleton fallbacks, the saving is k − h. It lies between 0 and k − 1. This counts openings only. Coordination and bounded polling can cost CPU, particularly on oversubscribed hosts. The constants controlling the spin and yield budgets are empirical tuning choices.

## 2. A staged change is equivalent to serial execution

[Staging and publication](../src/paged/parallel.rs) · [Serial mutations](../src/paged/change.rs)

**Invariants.** Within a file, allocated table and index roots increase strictly. They cannot be reused after a committed drop. Within a live table, inserts allocate increasing row IDs and deletes never recycle them. An exhausted allocator rejects the change. Every live row contributes exactly one canonical posting to each declared index and no two non-null keys coincide in a unique index.

Consider a staged candidate at publication, after any earlier jobs in this same group. It first checks the table root and the ordered index roots. With the supported schema operations, these identities imply the same column interpretation and the same index definitions. A drop and recreation receives a fresh identity. A future in-place schema operation would need an extra generation check.

- **Insert.** The mapped typed row is a function only of its literals and the validated schema. The final row ID and unique checks use the current writer state. This is exactly the serial insert at that point.
- **Update or delete.** Admission requires one equality lookup selecting one existing row under a unique non-null key. The candidate stores the physical ID and full original bytes. If these still match, the row still satisfies the predicate. Uniqueness excludes a second matching row. Assignments are typed literals, so the resulting row equals the serial result. Reusing an application key after deletion cannot pass the original physical ID check. Returning to the identical byte image at the same physical ID is safe for these value-based operations. This is not a history-based compare-and-swap.
- **Change or absence.** A stale automatic draft is discarded and the SQL runs at the current writer state. An explicit intent instead reports a conflict. A missing row on initial admission takes the normal SQL path, or fails explicit staging. A busy `try_commit` returns before making any change. Unique constraints are checked inside the publication transaction in every case.

**Index and total preservation.** Let r and s denote the old and new row, using an absent row for insert or delete. For each indexed column j remove the posting of r when needed and insert that of s when needed. Equal indexed values keep their existing posting. The physical ID is unchanged on update. This is precisely set difference followed by union with the required postings. Equal numeric zeroes have one index key while stored REAL payloads can keep distinct signs.

For a present row x define w(x) = 1, nⱼ(x) = 1 if field j is non-null and 0 otherwise, and zⱼ(x) equal to the integer in that field or zero for any other type. All contributions are zero for an absent row. Each total T for a contribution f is updated by

```text
T′ = T − f(r) + f(s) = Σ f(x) over the resulting live rows.
```

Induction from an empty table proves the totals invariant. With at most 2⁶³ − 1 live rows, each integer sum has magnitude at most (2⁶³ − 1) × 2⁶³ < 2¹²⁷ and fits a signed 128-bit accumulator. This argument makes no claim that binary floating-point summation is associative.

## 3. Group publication preserves serial order

For g eligible jobs in admission order, define S₀ as the state when publication begins. Let Sᵢ be the state after applying job i and recording its logical revision. By section 2, each successful transition satisfies Sᵢ = F(xᵢ, Sᵢ₋₁) for the data component. Each replication-enabled job finishes its own revision and resets its within-revision counter. Induction gives the serial composition, including each individual result and revision.

All group members arrived before publication and receive their results after the commit. The whole group can be placed in order at one visibility boundary. Other transactions see S₀ or Sg at this boundary. Intermediate states remain private. Overlapping calls can be ordered differently from wall-clock arrival across groups, processes and fallback paths.

An execution failure cannot publish a partially updated index. Independent retries of a failed group require confirmation that the original transaction aborted. Those retries are ordinary independent transactions with their own order, including possible interleavings. A commit error is ambiguous and never triggers automatic replay. There is no promise of exactly-once delivery after a client disconnects.

For g successful grouped writes, 1 ≤ g ≤ 32, the durable transaction count is 1 instead of g. The reduction is (g − 1)/g. In a simplified constant publication cost model with overhead D and remaining per-job costs pᵢ, the per-job amortized cost is D/g + Σpᵢ/g. This is an accounting identity under that model. It does not predict physical flush count, response time or speedup. Failed speculative groups can add work.

**Why unconditional zero wait is impossible here.** Two successful durable inserts of the same distinct row ID into an initially empty unique key would violate uniqueness. A correct implementation must select an order or reject one. Even a single uncontended successful durable request cannot complete before its required storage acknowledgement. If that acknowledgement takes arbitrary time, no fixed upper bound on successful latency follows. The nonwaiting option concerns acquisition of the writer slot only. Scheduling, allocation, page faults and durable storage remain outside that guarantee.

## 4. Verified conversion into a fresh Paged file

[Migration contract](../MIGRATION.md) · [Typed verification](../src/migration/proof.rs) · [Index verification](../src/paged/keys.rs)

Let X be the sequence of typed rows emitted by a supported adapter in one transfer snapshot, in table and within-table transfer order. The independent stream encoder writes table ordinal, row ordinal and arity as fixed-width numbers, then a different tag for every cell type. Integer and real payloads have fixed widths, booleans have one byte, and text has a byte count and exact UTF-8 bytes. Every field has one parse. Thus the encoding E is injective, including repeated rows, embedded NULs, NULL versus empty text and the two signs of real zero.

After closing and reopening the target, the verifier compares E(X) byte by byte with E(Y) for the target row sequence Y, including end of stream, per-table counts and the reviewed layout. Equality implies X = Y. It also recomputes each index posting from its referenced row. Canonical keys end in an eight-byte physical row ID. A fixed row can supply only one canonical key per index. Distinct observed B-tree entries therefore correspond to distinct rows. With exactly N entries and N live rows, this injection is a bijection. Equal non-null unique values have identical encoded prefixes and would be adjacent, so the adjacent-prefix check rules out duplicates.

The target name is published without replacing an existing file only after these checks. Verification costs at least a full row pass and one posting pass per index, plus referenced row lookups. For N rows, J indexes, B-tree fanout B and fixed-size keys, the latter use O(JN log_B(N+1)) tree steps. Variable-size data also costs bytes read and compared. The typed verification stream occupies temporary disk proportional to its encoded input size. A source schema review does not freeze row values or authenticate a particular server. These guarantees cover the mapped stream, subject to adapter fidelity and source visibility. They cannot recover hidden rows, omitted objects, source-specific semantics or later commits.

## Reproduce the checks

```sh
cargo test --locked --no-default-features --lib paged::parallel
cargo test --locked --no-default-features --test paged_concurrency --test migration
cargo test --locked --no-default-features --lib migration
cargo run --release --locked --no-default-features --example contention -- --smoke
```

The [finite differential test](../src/paged/parallel_tests.rs) enumerates 8³ = 512 ordered triples of changes, all staged from the same initial two-row version. It checks all 1,536 resulting prefixes against serial in-memory execution for affected counts, actual rows, exact totals and both physical indexes. Other tests force contention, group abort, stale IDs, shared views, independent opens, replication and restart. This finite set leaves other schemas, operations and schedules outside its coverage. [Performance measurements](../benchmarks/contention/README.md) describe the tested machine. A mathematical proof of globally minimal latency for all workloads and hardware is outside the claims above.
