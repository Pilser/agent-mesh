# MUTATION.md — mesh-testkit (WP-M08)

For each check, the **one-line break** that makes it red. A check that cannot be
made red is not testing what it claims; the one place nothing can be broken yet
(S-5) is stated honestly.

Legend: **real** = exercises production code over the real wire (HTTP/loopback)
or the real store/sync sites; **store** = drives the real `MeshStore` API;
**pure** = calls a pure validator; **env** = environment-inert advisory.

| # | Check | Type | One-line break that makes it red |
|---|---|---|---|
| 1 | S-1 two nodes converge to identical tables | real (store + real sync over loopback) | Comment out the `sync_from(&a, &b_id, …)` direction — `pa == pb` fails (B's agent never reaches A). |
| 2 | S-2 same ops twice change nothing | real | Remove the `op_id` dedup in `apply_remote_op` — `re_applied` becomes nonzero. |
| 3 | S-3 LWW loser not logged | store | Replace the LWW `WHERE` guard in `CHANNEL_UPSERT` with an unconditional upsert — the loser overwrites and `logged` becomes true. |
| 4 | S-4 backlog drains in one drain | real | Make `drain_pages` break after the first non-full page (drop the "full page → pull again" loop) — `applied < 550`. |
| 5 | S-5 tombstone keeps entity alive on behind peer | store (defensive) | **No mutation currently exists**: no GC (TTL sweep) is implemented in the store, so there is nothing to prematurely trigger. The check guards the invariant but is green by construction until a GC path lands. A real mutation will be: have GC drop a tombstone's target while a peer is behind. |
| 6 | D-1 node delivers only to its own agents | real (route) | Drop the `agent.node_id == self_node` re-check in the send route's enqueue loop — an intent is created for the remote-hosted agent. |
| 7 | D-2 same message twice → one intent | store | Remove `ON CONFLICT(message_id, agent_id) DO UPDATE` from `enqueue_delivery` — `due_deliveries` returns 2 rows. |
| 8 | D-3 admitted only on 2xx | real (DeliveryClient) | Change `deliver` to treat every response as `Admitted` (drop the `200..=299` range check). |
| 9 | D-4 silent → "queue" | real (DeliveryClient) | Make `delivery_mode(true)` return `"wake"`. |
| 10 | C-4 no auth when password unset | real (DeliveryClient) | Always attach `basic_auth` even when `password` is `None`. |
| 11 | D-5 agent_operator gets no delivery intent | real (route) | Drop the `is_operator` skip in the send route's enqueue loop. |
| 12 | A-2 /peer/* without bearer is 401 | real (Server) | Skip the `peer_authorized` check in `route_peer` — the no-bearer GET returns 200 and the pushed op lands. |
| 13 | A-3 client id/sender/created_at ignored | real (Server) | Copy client `id`/`sender`/`created_at` into the envelope instead of minting them. |
| 14 | A-4 invalid class/target is 4xx, DB unchanged | real (Server) | Move validation after `insert_local_message` (or return 2xx on `invalid_target`) — a row/op is written. |
| 15 | P-2 class↔target rule | pure | Make `validate_class_target` accept a `dm` with no `recipient`. |
| 16 | C-3 undefined env var inert | env (advisory) | A keyed-off unknown env var; the `mesh-app` config that reads env vars is still a skeleton, so this check is advisory. |
