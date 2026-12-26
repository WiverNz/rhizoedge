# ADR-034 - Local events and delivery

Proposed, 2026-12-26. Extends ADR-004, ADR-005 and ADR-027.

Use one read model across existing domain histories and new observer facts.
Preserve domain IDs, prefix by stream, order by occurrence and ID. Never
copy raw MQTT, audit bodies, exception strings or arbitrary detail to delivery.
A separate Hub worker evaluates accepted live evidence and persists episodes
and pending deliveries together. A second worker owns external I/O. Neither
has an actuation interface. Acknowledgement changes only an episode.
Keep Cloud as the existing idempotent append-only sink. Only the originating
Hub delivers. No new firmware requirement. One local operator for now.
