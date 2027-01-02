# ADR 0042 — The audit trail is sent to the organisation's log collection, entry by entry

Status: **accepted** (2027-01-02, roadmap item B6) · Date: 2027-01-02

## Context

The audit trail is sealed in a chain ([ADR 0031](0031-the-audit-trail-is-sealed-in-a-chain.md)), and a
seal proves something only when a copy of it is where the database's owner cannot change it. Until now
that copy was a line in the worker's log, for the host's own log forwarding to pick up. The line leaves
out the entry's detail, and nobody notices when the forwarding stops.

## Decision

1. **The worker sends each audit entry and each seal itself**, in full, to one address
   (`APELORA_AUDIT_STREAM_URL`), as an HTTPS POST with one JSON object. Log collectors commonly accept
   that, so there is no collector-specific format and no new dependency.
2. **It uses the outbox.** The message is written in the transaction of the change it describes. It
   counts as delivered when the collector answers 2xx, and is kept until then. The alert *Messages are
   not being delivered* tells when that takes too long.
3. **At least once, and not strictly in order.** An entry whose answer was lost comes again with the same
   `eventId`, and a retried entry can come after a newer one. Each entry has its `id` and time to sort by.
4. **The address and the token are settings of the host**, not of the Console. Whoever may change them
   can send the whole trail elsewhere. They are never shown, logged or named in an error. The address
   must be HTTPS, or on the worker's own host.
5. **A collector that is down holds up nothing else.** When it does not answer, or refuses in a
   way that would meet every entry (any answer but 2xx, 400, 413 and 422), the stream rests for 30
   seconds and the entries are put off together. Alerts go first in every pass, and a pass ends after ten seconds.
6. **The log line stays**, and does not wait for the collector.
7. **No signature on the request.** TLS proves the collector to Apelora and the token proves Apelora to
   the collector. Whether the entries are complete and unchanged is what the seals are for.

## Consequences

- A collector can hold more than the log did: the detail of an entry, and the name of who acted. The
  organisation's rules for personal data apply there.
- Entries go one at a time. With a collector that answers in 20 ms that is about 50 a second, far above
  what people cause, but after a long outage the backlog takes time.
- An entry the collector refuses for its content is tried again every five minutes and fires the alert,
  rather than being dropped.
- Entries from before the address was set were delivered to the log already and are not sent. An export
  covers them.
- Retention with archives, and pseudonymisation, are still to be decided in B6.
