# ADR-034 - Local events and delivery

Proposed, 2026-12-26. Extends ADR-004, ADR-005 and ADR-027.

Use one read model across existing domain histories and new observer facts.
Preserve domain IDs, prefix by stream, order by occurrence and ID. Never
copy raw MQTT, audit bodies, exception strings or arbitrary detail to delivery.
A separate Hub worker evaluates accepted live evidence and persists episodes
and pending deliveries together. A second worker owns external I/O. Neither
has an actuation interface. Acknowledgement changes only an episode.
Transitions that can begin and end between two passes are queued by SQLite
triggers in the transaction of their accepted domain write, and replayed in
order. Triggers do SQL only. Everything else is polled. Ordered per-chat
delivery rules and one delivery-only escalation per episode share the same
queue. Keep Cloud as the existing idempotent append-only sink: the Hub's
observer facts travel as observer.event, Cloud reads them and sends nothing.
Only the originating Hub delivers. Provider credentials stay outside SQLite
and synchronization. No new firmware requirement. One local operator for now.
