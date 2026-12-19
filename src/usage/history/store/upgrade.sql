-- Only inspect Codex parent counts and responses for provenance repairs.
-- Collect IDs from the two partial indexes before reading the JSON in row order.
WITH candidates(id) AS MATERIALIZED (
    SELECT id FROM observations
    WHERE json_extract(evidence,'$.kind')='token_count'
      AND json_extract(evidence,'$.parent_session') IS NOT NULL
    UNION
    SELECT id FROM observations WHERE json_extract(evidence,'$.kind')='token_usage_record'
),
-- A bare count owns its counter key. A paired count can also name that key
-- from its response. Inspect both orientations before choosing a day.
counter_keys(id,k) AS (
    SELECT id,event_key FROM observations WHERE event_key LIKE '["codex_count",%'
    UNION ALL
    SELECT id,related_key FROM observations WHERE related_key LIKE '["codex_count",%'
),
-- A normal response/count pair shares a key. Look for additional observations.
repeated AS (
    SELECT event_key FROM observations
    WHERE event_key LIKE '["codex_response",%'
    GROUP BY event_key
    HAVING count(*)>2
),
-- Only repeated Claude messages shared across sessions can change copy
-- eligibility when the winning streaming observation changes.
runs AS (
    SELECT json_extract(evidence,'$.message') AS message, min(id) AS id, count(*) AS n
    FROM observations WHERE json_extract(evidence,'$.message') IS NOT NULL
    GROUP BY json_extract(evidence,'$.message'),json_extract(evidence,'$.session')
)
SELECT o.id FROM candidates c CROSS JOIN observations o ON o.id=c.id
WHERE (json_type(canonical,'$.payload_turn_id') IS NOT NULL
       AND json_extract(canonical,'$.payload_turn_id') IS NOT json_extract(canonical,'$.context.turn_id'))
   OR (json_extract(o.evidence,'$.parent_session') IS NOT NULL
       AND unixepoch(json_extract(canonical,'$.timestamp'))<=unixepoch(json_extract(canonical,'$.context.session_timestamp')))
UNION
SELECT min(id) FROM counter_keys GROUP BY k HAVING min(id)<>max(id)
UNION
SELECT min(o.id) FROM repeated r JOIN observations o ON o.event_key=r.event_key
WHERE json_extract(o.evidence,'$.kind')='token_count'
GROUP BY r.event_key HAVING count(*)>1
UNION
SELECT id FROM runs WHERE n>1
  AND message IN (SELECT message FROM runs GROUP BY message HAVING count(*)>1)
