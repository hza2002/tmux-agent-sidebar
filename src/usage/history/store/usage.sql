-- The collector only stores exceptional turn corrections on events.
-- Old ledgers can still name an explicit compaction turn before migration.
WITH selected AS (
    SELECT e.record, e.event_key, e.ts, o.evidence, o.canonical, o.source_path, o.source_offset,
           -- A response without thread_id can use its root session as
           -- a deduplication key. Direct observations belong to the child.
           CASE WHEN json_extract(o.canonical,'$.context.parent_thread_id') IS NOT NULL
                THEN json_extract(o.canonical,'$.context.id')
                ELSE json_extract(o.evidence,'$.session')
           END AS owner,
           CASE WHEN json_type(e.record,'$.codex_turn') IS NOT NULL
                    THEN json_extract(e.record,'$.codex_turn')
                WHEN json_extract(o.evidence,'$.kind')='token_usage_record'
                     AND json_type(o.canonical,'$.payload_turn_id') IS NOT NULL
                    THEN json_extract(o.canonical,'$.payload_turn_id')
                ELSE json_extract(o.evidence,'$.turn')
           END AS turn
    FROM events e JOIN observations o ON o.id=e.observation_id
    WHERE e.ts>=?1 AND e.ts<?2
)
SELECT e.record, direct.value, e.canonical,
       CASE WHEN e.ts>=?3 AND direct.value IS NULL
            AND json_extract(e.evidence,'$.parent_session') IS NOT NULL AND e.turn IS NOT NULL THEN (
           -- Only inheritance requires walking the full alias graph.
           WITH RECURSIVE linked(k) AS (
               SELECT e.event_key
               UNION
               SELECT a.related_key FROM linked l JOIN observations a ON a.event_key=l.k
               WHERE a.related_key IS NOT NULL
               UNION
               SELECT a.event_key FROM linked l JOIN observations a ON a.related_key=l.k
           )
           -- Only the owning thread can supply lineage. Copies in another
           -- thread's fork prefix cannot compete with the original response.
           SELECT min(r.canonical) FROM linked l JOIN observations r ON r.event_key=l.k
           WHERE json_extract(r.evidence,'$.kind')='token_usage_record'
             AND json_extract(r.canonical,'$.context.id')=e.owner
           -- The one distinct response must own the accepted event. A
           -- rejected source revision cannot grant an older count identity.
           HAVING min(r.canonical)=max(r.canonical) AND min(r.event_key)=e.event_key
             -- Only a proven compaction can precede its child turn_context.
             AND (json_extract(min(r.canonical),'$.payload_turn_id')=json_extract(e.evidence,'$.turn')
                 OR EXISTS (SELECT 1 FROM observations m WHERE m.event_key=e.event_key
                     AND json_extract(m.canonical,'$.context.id')=e.owner
                     AND json_extract(m.evidence,'$.kind')='compacted'))
       ) END AS response, e.event_key,
       CASE WHEN e.ts>=?3 AND direct.value IS NULL AND json_extract(e.evidence,'$.parent_session') IS NULL
            THEN e.turn END AS local_turn, e.source_path, e.source_offset
FROM selected e
LEFT JOIN metadata direct ON direct.key='codex_turn:' || json_array(e.owner,e.turn)
ORDER BY e.ts
