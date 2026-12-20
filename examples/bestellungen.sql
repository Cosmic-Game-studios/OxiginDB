SELECT b.id, k.name AS kunde, k.stadt,
       b.status, b.betrag_eur, b.datum
FROM bestellungen AS b
JOIN kunden AS k ON k.id = b.kunde_id
ORDER BY b.datum DESC, b.id DESC
LIMIT 50;
