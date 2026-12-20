SELECT k.stadt, SUM(b.betrag_eur) AS umsatz_eur
FROM bestellungen AS b
JOIN kunden AS k ON b.kunde_id = k.id
WHERE b.status = 'Bezahlt' OR b.status = 'Versendet'
GROUP BY k.stadt
ORDER BY umsatz_eur DESC
LIMIT 10;
