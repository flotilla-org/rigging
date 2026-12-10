# What a shared crate of table message types must hold

Research for [rigging#83](https://github.com/flotilla-org/rigging/issues/83), under the map [rigging#82](https://github.com/flotilla-org/rigging/issues/82).

## Question

What must one shared crate of table message types hold, and where do the copies differ today?

## Sources read

All read-only, at these commits:

- flotilla `origin/main` at `da4a2a9c`:
  - `crates/flotilla-protocol/src/table.rs` and `table.cddl` (the message types).
  - `crates/flotilla-daemon/src/server/tables.rs` and `tables/{query,decided,filter}.rs` (the server).
  - `crates/flotilla-schema/src/{descriptor,frictionless,layout,describe}.rs` (`Table`, `ColumnDef`, `Described`, `Layout`, `Describe`).
  - `crates/flotilla-verbs/src/subject.rs` (`SubjectTable`).
  - The `DESCRIBED` marks in `flotilla-state-machines` (`agent_session.rs`, `convoy.rs`, `vessel.rs`), `flotilla-provisioning` (`stored/{terminal_session,process,environment}.rs`) and `flotilla-store/src/convoy.rs`.
  - `docs/tables.md`.
  - `crates/flotilla-daemon/src/server/http/table_tests.rs` (the doc-list checks).
- binnacle `main` at `6819ec0`:
  - `crates/binnacle-described/src/{message,facet,listing,scope,source,clause,wire}.rs`.
  - `crates/binnacle-testkit/src/fake_tables/{mod,data}.rs`.
- rigging `main` at `c68e220`: `crates/rigging-verbs/src/lib.rs` (the precedent for a shared, sans-IO client model).

Below, "server" means flotilla's code, "docs" means `docs/tables.md`, "mirror" means `binnacle-described`, and "fake" means `binnacle-testkit::fake_tables`.

## How the copies relate today

- There are two real implementations of the message types. Flotilla has `flotilla_protocol::table::Message`, a serde enum. Binnacle has `binnacle_described::Message`, a hand-written decoder and encoder over its own `Wire` value.
- The schema has no typed form on the server. The server builds it as a `serde_json::Value` (`Table::frictionless`, `flotilla-schema/src/frictionless.rs`). The mirror parses that JSON into typed `Schema`, `Field`, `ForeignKey`, `Subject` and `Facet`.
- The listing (`GET /tables`) is also JSON built by hand (`TableSource::list`, `tables.rs`). The mirror has a typed `Listing`.
- The fake has no types of its own. It encodes with the mirror's types, so it can only express what the mirror models.
- Flotilla already checks itself against the mirror. `flotilla-daemon` dev-depends on `binnacle-described`. `table_tests.rs`, `tests/integration/dummy_fleet.rs` and `fearnought.rs` decode the server's output through it.
- Binnacle already depends on rigging (`rigging-condition`, `rigging-verbs`). So a rigging crate could serve both sides without a new dependency direction.
- `table.cddl` is not checked by any test, and nothing references it. It was last changed in flotilla #3591 (`66d707779`, 2026-10-20).

## Messages

The rows stream has nine message types. Each is a map with a `type` field.

| `type` | Server (`table.rs`) | Docs | Mirror (`message.rs`) | CDDL | Fake |
|---|---|---|---|---|---|
| `table` | `table`, `schema` (JSON), `incarnation`, `sequence`, all required | same | every field but `schema` optional | same as server | sends it |
| `rows` | `rows`, `sequence`, `partial`, `cursor` | same | `sequence` optional | same | sends it |
| `synced` | `sequence` | same | `sequence` optional | same | sends it |
| `upsert` | `key`, `row`, `sequence` | same | **no `sequence`** | same | no `sequence` |
| `delete` | `key`, `sequence` | same | **no `sequence`** | same | no `sequence` |
| `progress` | `sequence` | same | `sequence` optional | same | sends it |
| `resync` | `reason` | same | **no `reason`** (unit variant) | same | no `reason` |
| `count` | `count`, `total`, `estimate`, `sequence` | same | `total` optional, **no `sequence`** | **no `total`** | sends `total`, no `sequence` |
| `values` | `field`, `values: [{value, count}]`, `more`, `sequence` | same | `values` as `(Wire, u64)` pairs, `sequence` optional | **missing** | sends it |
| other | refused by serde | — | kept as `Other { kind, body }` | — | — |

Message disagreements:

- **The mirror drops fields the server sends.** It drops `sequence` on `upsert`, `delete` and `count`, and `reason` on `resync`. Re-encoding a server message through the mirror loses them. So the fake cannot send them, and a client cannot log why it resynced.
- **The mirror makes every `sequence` optional; the server makes them required.** The mirror's reading suits a small publisher, which may have no source position. The server's suits flotilla, where `sequence` drives cursors and resume.
- **The CDDL is stale.** It lacks the `values` message (added in #4363, `f9c00addc`, 2026-11-16) and `count.total`.
- **Unknown messages.** The mirror keeps an unknown `type` as `Other`. The server's serde enum rejects it. Flotilla's compatibility work (#4728, `bc05d403a`) calls for tolerant readers. A shared type needs the mirror's behaviour.
- **Large integers.** The server writes integers beyond ±2^53 in JSON as `{"u64":"…"}` or `{"i64":"…"}`, and its `integer` deserializer reads either form. The mirror's `Wire::from_json` does not read the tagged form. A tagged `sequence` or `count` decodes as a map, and the field reads as absent or fails. No real table reaches 2^53 yet, so this is latent.
- **Order and batching.** Only the server and docs define the order (`[resync]`, `table`, `[count]`, `[values]`…, `rows`+, `synced`, then changes) and the split of `rows` into batches of at most 512 KiB (`batches`, `tables.rs`). The fake follows the order and sends one `rows`.

## Schema

The `schema` of a `table` message, and the body of `GET /tables/{table}`, is a Frictionless-style object.

| Key | Server writes | Docs | Mirror reads |
|---|---|---|---|
| `fields` | always | yes | required; a duplicate name is an error |
| `primaryKey` | always, key columns first | yes | yes (string or list) |
| `foreignKeys` | always (may be empty) | yes | yes; `reference.resource: ""` means this table |
| `subject` | `{field, kind?}` | yes | yes; dropped if `field` is not a field; empty `kind` reads as none |
| `facets` | only when some | yes | yes; a facet naming unknown fields is dropped or trimmed |

### Field properties

| Property | Server | Docs | Mirror | Fake |
|---|---|---|---|---|
| `name` | yes | yes | yes | yes |
| `type` | `integer`, `number`, `boolean`, `string`, `datetime`, `object`, `address`, and `array` (see below) | the first seven | those seven, `array`, and any other kept as `Other` | uses a subset |
| `constraints.required` | always | yes | yes | yes |
| `constraints.enum` | on enum columns | yes | yes, as a fallback (`clause.rs`) | — |
| `categories` | never; a test asserts it is absent (`frictionless.rs`) | not mentioned | read first, before `constraints.enum` | — |
| `format: binary` | on blob columns | yes | kept as an open property | — |
| `title` | yes | yes | yes | yes |
| `roles` | yes | yes | yes | yes |
| `sortable` | yes | yes | yes | yes |
| `whereOperators` | yes | yes | yes; decides what the client sends as `where` | yes |
| `unit` (UCUM) | never | not mentioned | yes | used in the generated table |
| `additionalProperties`, `items` | on `metadata.labels` and `status.conditions` | `additionalProperties` only | kept as open properties | — |

Field disagreements:

- **`array` is served but not documented.** The server's resource tables override `status.conditions` to `type: array` with `items` (`descriptor()` in `tables.rs`). The docs' checked list of field types has no `array`. The doc-list test (`table_tests.rs`) builds a synthetic layout, so this override escapes it.
- **Enums have two spellings.** The server writes `constraints.enum`. The mirror and fake prefer Frictionless v2 `categories`, which also carries labels. A shared crate must pick one spelling, or define how they combine.
- **`unit` exists only on the client side.** The mirror reads it, the fake uses it, and the server never writes it.

### Roles

| Role | Server writes | Docs | Mirror uses it for |
|---|---|---|---|
| `key` | key columns | yes | layout: key columns first (`layout.rs`) |
| `state` | `status.phase`, engine state labels | yes | layout ordering; the default `state` of a facet |
| `since` | state-entered time (`flotilla-schema/src/state.rs`) | yes | nothing in Rust (web fixtures only) |
| `time` | event times | yes | relative date formatting (`binnacle-format` `Role::Time`) |
| `caption` | 6 marks | yes | card title (`Schema::role_fields`) |
| `badge` | 11 marks | yes | card badges |
| `ref` | reference columns | yes | nothing |
| `sequence` | log position | yes | nothing |
| `transition-from`, `transition-to` | `.log` tables | yes | nothing |
| `unread` | the `unread` column of a closed kind (`layout.rs`, `Layout::closed`) | **missing** | nothing |

- The docs miss `unread`.
- The docs' list of badges is short: it omits `process`'s `harness`, `model` and `shape`, and `convoys`' `status.message`.

### Relations

Both sides know two relations on a foreign key: `parent` and `facet-of`. The mirror keeps any other name as `Relation::Other`.

- `parent` is written from `Described::Parent { column, table, key }`, as a one-field key.
- `facet-of` is written on a reference column's key when `Described::FacetOf(column)` names it.
- A parent-child table key (`TableSet::frictionless`) has no relation.
- The mirror reads a relation only where all of its fields are non-null. The server and docs say nothing about this.

### Subject

- Shape `{field, kind?}`. Same on all sides. A missing `kind` means each row's kind is its address's last segment (binnacle#422). The mirror's `address_kind` implements that.
- The server requires the subject field to be an `address` column (`Table::declare_subject` asserts it). The mirror only checks the field exists.

### Facets

A facet has `recipe`, `label`, `presentation`, either `endpoint` (recipe field → table field) or `argv` (templates `{field}`, `{address}`, `{{` `}}`), and optional `state`, `reachable`, `reason`.

| | Server (`Described::Facet` / `Command`) | Docs | Mirror (`facet.rs`) |
|---|---|---|---|
| `label` | always written | yes | optional |
| `presentation` | when set | **not documented** | yes; groups facets into presentations |
| `state` | always for `Facet`; with `Reach` for `Command` | yes | optional; defaults to the table's first `state` field |
| `reachable` | yes | yes | optional; absent means always reachable |
| `reason` | yes | yes | optional |
| template escapes `{{` `}}` | not used | not documented | defined |

Recipes in use on the server:

- `cleat-session` (`terminal_session`, flotilla-provisioning). Endpoint fields `scope`, `name`, `label`, `session`, `host`, `runtime_root`, `daemon`.
- `agent-session` (`process`, flotilla-provisioning). Endpoint fields `scope`, `name`, `label`, `thread`.
- `command` (`agent_session`'s Attach: `flotilla attach {address}`, `presentation: terminal`).

The mirror's doc comment also names `jackstay` and `url`. No server emits them.

**The docs are out of date on `cleat-session`.** They give its endpoint as `session`, `pool`, `host`. The code sends the Tender publication split (`scope`, `name`, `label`) plus `session` and a host fallback. Each recipe's endpoint field names form a contract between the publisher and whatever opens it (Wheelhouse). Nothing shared records them.

## Listing (`GET /tables`)

`{"kinds":[{kind, root, tables, subjects?, facets?, query?}]}`.

- **`query`** is written for named-query families (`tables/query.rs`). The docs mention it. The mirror's `ListedKind` drops it.
- **`facets` differ in meaning.** The server lists every subject table under `facets` too, whether or not it has facets (`TableSource::list`). The mirror's doc says `facets` holds tables "whose descriptions have `facets`".
- The fake builds a kind name from the table name (`convoys` → `Convoy`). It writes `subjects` and `facets` only from the table's own schema.

## Rows request

| Parameter | Server | Mirror sends | Fake honours |
|---|---|---|---|
| `where`, `scope` | yes | yes | yes |
| `values` | yes; unfilterable → `unsupported_filter` | yes | yes; unfilterable → `unknown_column` |
| `count` | `exact`, `estimate` | always `exact` | `exact` only |
| `watch` | bare or `true` | always | yes |
| `limit` | 1–10000, default 200 | always 10000 (`ROW_CAP`) | yes, no bounds check |
| `cursor` | keyset, bad → `resync` | never | offset cursor `o<n>`; bad → 400 `invalid_cursor` |
| `offset`, `sort`, `columns` | yes | never | ignored |
| `namespace` | absent = every namespace | **always required** | **absent = namespace `default`, empty** |
| `query` | named-query tables | never | — |
| `format` / `Accept` | full table (docs: Formats) | `Accept` | `Accept` only |

- **`namespace`.** The server changed in #4550 (`2f8e2a443`, 2026-12-01): an absent `namespace` now reads every namespace. Binnacle predates that. The mirror's `Scope` refuses to exist without a namespace. Its doc says a request without one "silently gets no rows" (`scope.rs`, from binnacle #319). The fake serves an empty `default` namespace "as flotillad does" (binnacle #329). Both describe flotillad as it was before 2026-12-01.
- **Error codes.** The fake's `invalid_cursor`, `method_not_allowed` and `internal` are not in the server's list. The server's list (docs: Errors) has no shared type.

## Protocol versus flotilla-specific

### Protocol: belongs in the shared crate

- The nine messages, their fields, and the stream order.
- Both encodings: JSON Lines and CBOR sequences. Also the JSON tagged-integer profile above 2^53, and tolerance of unknown message types and keys.
- The schema: `fields`, `primaryKey`, `foreignKeys` with `relation`, `subject`, `facets`. Unknown field properties must be kept.
- The field types, including `address` and `array`. The constraints `required` and `enum`.
- The role, relation and recipe names as open string vocabularies, with constants for the known ones.
- The facet shape: endpoint or argv, the template syntax, and reach (`state`, `reachable`, `reason`).
- The listing shape.
- The rows request parameters, the error object `{code, message}` and its codes, and the media types.
- The `where`-operator sets per type. The condition language itself is already shared, in `rigging-condition`.

### Flotilla-specific: stays out, or is only a parameter

- **`namespace`.** It comes from flotilla's resource kinds (`metadata.namespace`). A generic publisher has none. The shared request type should make it optional, as the server does now.
- **Resource-table columns**: `metadata.*`, `status.phase`, `status.conditions`, `spec`, `status` (`descriptor()` in `tables.rs`).
- **Replication keys**: `resource.home` and `resource.name` ahead of engine table keys, the `<column>.home` and `<column>.kind` companion columns, and `resource_identity` (`Table::with_natural_references`).
- **`.log` tables** and their roles `sequence`, `transition-from`, `transition-to`. The `unread` role. The `mermaid` and `observed` formats, and the `no_machine` error.
- **Named queries**: the `query` parameter and listing key. Incarnation values (`durable`, the daemon run, query materialisations).
- **Storage**: `ColumnType`, `TableSet`, `Layout`, `Describe` and `RowWriter`. These describe flotilla's store and its derive.
- **The server's read machinery**: `Described::Joined`, `Computed` and `Part`, `NamedByAddress`, `Withdrawn`, `Retired`. They shape rows before they are sent. Only `Role`, `Parent`, `FacetOf`, `Facet` and `Command` reach the wire, and those are what the shared schema types must express.
- **Provisioning recipes**: the endpoint field names of `cleat-session` and `agent-session` (flotilla-provisioning). The recipe names are protocol. Each recipe's fields are a contract with its opener.
- **The WebSocket surface** (`/v1/surface`): `hello`, `subscribe`, `wait_subscribe`, `command`, and the `flotilla.surface.v1` subprotocols. It carries the same table messages plus an `id`. The rest is flotilla's. Binnacle does not speak it.
- **Auth**: user, environment and hook tokens.

## Answer

A shared crate of table message types must hold:

1. **`Message`**: the nine types with every field the server sends, a kept `Other`, and `sequence` optional on read. Also `ValueCount` and `Row`. One codec for JSON Lines (with tagged integers) and one for CBOR sequences.
2. **Typed `Schema`**: `Field` (keeping unknown properties), `FieldType` (with `address` and `array`), `ForeignKey`, `Relation`, `Subject`, `Facet`, `Endpoint`, plus the template expander. The server should build this type and serialize it, not hand-built JSON.
3. **`Listing`**, with `query`, and one agreed meaning for `facets`.
4. **The rows request**: its parameters (with `namespace` optional), and the error object and codes.
5. **The vocabularies** as constants over open strings: roles, relations, recipes, `where` operators per type, media types.

It should not hold `Layout`, `Describe`, `Described`'s read marks, `ColumnType` or any storage type. Those are flotilla's producer machinery, and choosing their home is rigging#85's question. The crate fits beside `rigging-verbs`: sans-IO, with no project dependencies.

Moving to one crate also settles these disagreements:

- The mirror drops `sequence` on `upsert`, `delete` and `count`, and `reason` on `resync`.
- The mirror cannot read tagged large integers.
- The CDDL lacks `values` and `total`.
- `array` and `unread` are undocumented.
- Enums are spelled two ways (`constraints.enum` and `categories`).
- `unit` exists on the client side only.
- The docs give stale endpoint fields for `cleat-session`.
- `presentation` is undocumented.
- The listing's `facets` mean different things, and the mirror drops `query`.
- `namespace` handling differs between the server, the mirror's `Scope` and the fake.

## Open questions for later tickets

- **Enum spelling**: `constraints.enum` only, `categories` only, or both with defined precedence? Clients need labels, and `categories` carries them.
- **Recipe endpoint fields**: who owns them? Should they live in the shared crate, in each recipe's opener, or in Tender's publication contract (rigging#87, #88)?
- **The WebSocket surface**: is its subscribe envelope protocol too, so other publishers serve it? Or is it flotilla's alone?
- **`table.cddl`**: generate it, test it against the shared types, or delete it.
