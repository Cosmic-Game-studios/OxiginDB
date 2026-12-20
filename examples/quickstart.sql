-- Run this file in an empty database or with oxigindb --memory.
CREATE TABLE readings (
    id INTEGER PRIMARY KEY,
    room TEXT NOT NULL,
    temperature REAL NOT NULL
);
INSERT INTO readings VALUES
    (1, 'Studio', 21.0),
    (2, 'Garden', 16.0),
    (3, 'Studio', 23.0);
CREATE INDEX by_room ON readings(room);

SELECT room, AVG(temperature) AS mean_c
FROM readings
GROUP BY room
ORDER BY mean_c DESC;
