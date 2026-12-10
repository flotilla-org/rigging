# What open address kinds take, starting from flotilla-address

Research for [rigging#84](https://github.com/flotilla-org/rigging/issues/84), on the map
[rigging#82](https://github.com/flotilla-org/rigging/issues/82). Read-only.

Sources, as read on 2026-12-10:

- flotilla `origin/main` at `da4a2a9c5`.
- rigging `origin/main` at `c68e220`.
- binnacle `main` at `6819ec0` (fresh clone).
- ADR 0066, deleted from flotilla in `111d008cf` (#4067); read at `111d008cf^:docs/adr/0066-addresses-name-things-by-natural-key.md`.
  Its amendments live in flotilla's `CONTEXT.md` (lines 67 and 73).
- porthole's earlier research, `docs/research/tables-and-verbs-outside-flotilla.md` on branch
  `research/tables-and-verbs-outside-flotilla` (`42dfacb`).

## Answer in brief

- `flotilla-address` mixes two layers. One is a generic address format: `kind:value` segments, canonical
  percent-encoding, segment-boundary prefixes. The other is flotilla's own grammar: 20 kinds, which kind may
  follow which, per-kind value rules, forges, record names and lenient input.
- Nothing outside flotilla depends on the closed enum. rigging-verbs and binnacle-described already carry kinds as
  plain strings. rigging-condition takes the address check as a hook.
- Inside flotilla the enum is used widely: 63 files and 247 lines outside the crate name a variant, plus the
  schema, verbs and derive crates that type a table or verb subject as `flotilla_address::Kind`.
- An open kind needs: a kind token type that any publisher can make; an `Address` whose parse checks only the
  format; and a hook where flotilla plugs in `may_follow` and its value rules. flotilla can keep its enum as a typed
  view over its own tokens.
- The generic layer drags in only `serde`. `sha2` and `serde_json` serve flotilla's parts (record names and the
  old condition grammar), which stay in flotilla.

## What flotilla-address holds

`crates/flotilla-address`, added in `d4ae75457` (#3360) as ADR 0066 rollout step 1. Its `Cargo.toml` says it
depends on no other flotilla crate "so ... sibling projects can adopt it on its own".

| Module | What it holds | Layer |
|---|---|---|
| `kind.rs` | `Kind`, a closed enum of 20 kinds; `as_str` tokens (`cr` for `ChangeRequest`); `Kind::ALL`; `may_follow`, "the whole shape grammar"; `FromStr` over `ALL` | flotilla |
| `address.rs` | `Segment { kind: Kind, value }`; `Address { segments, of, text }`; constructors (`project`, `repository`, `change_request`, `usage`, `message`, `root`, `child`, `artifact`); `push` (shape and value checks); `kind`, `name`, `get`, `parent`, `is_under`, `descendant_bounds`; canonical `FromStr`; serde as a string; identity, order and hash by canonical text | mixed |
| `encoding.rs` | `encode`, `decode_canonical`: only RFC 3986 unreserved bytes stay bare, uppercase hex, non-canonical escapes refused | generic |
| `forge.rs` | `Forge`, `ForgeKind` (GitHub, Forgejo) and each kind's case rule, `ForgeLookup`, `BuiltinForges`, `GITHUB_FORGE_ID` | flotilla |
| `lenient.rs` | `resolve`: short forms (`cr/github/org/repo/42`), PR URLs, hosts, mixed case, to canonical | flotilla |
| `completion.rs` | `complete`: fills a partial address from a context; uses `Kind::ALL` and `may_follow` | flotilla |
| `record.rs` | `record_name`, `message_record_name`: the join from an address to a stored record's name; an exhaustive match on `Kind`; uses `sha2` | flotilla |
| `reference.rs` | `Reference` (address plus `Revision`) | flotilla, though generic in shape |
| `condition.rs` | `Condition`, `Template`, `Variable`, `FieldPath`, `Operator`: ADR 0066's leaf condition grammar (`$cr .checks == passing`); uses `serde_json` for quoting | flotilla |
| `lib.rs` | `Error`, whose `Shape`, `InvalidValue` and `UnknownKind` variants carry a `Kind` | mixed |

Rules inside `Address::push` (`address.rs`) that are flotilla's:

- `kind.may_follow(parent)` (`Error::Shape`).
- No `artifact:` under a host's role (`ArtifactUnderHostRole`, ADR 0066 amendment, `3818d50dc`).
- A usage account is trimmed and lowercase.
- `validate_value`: a forge id's form; usage providers lowercase; `cr` and `issue` are numbers without sign or
  leading zero; `commit` is a 40- or 64-character lowercase SHA.
- A `repo` must be built with its forge (`RepositoryNeedsForge`), and under `forge:github` it must be lowercase.
- `of:` is valid only directly after `artifact:`, must end the address, and an `artifact:` needs one
  (`OfNotAfterArtifact`, `OfNotLast`, `ArtifactWithoutSubject`).

ADR 0066 §4 states the enum is closed on purpose: "Adding a kind changes the parser ... it is a deliberate change,
not an extension point", and an unknown kind fails the parse. That reasoning is about flotilla's stored data. The
fingerprint handshake keeps hosts of different generations apart, so a new kind is only read by its own generation
or later.

## What depends on the closed enum

### flotilla

- 26 `Cargo.toml` files name `flotilla-address` (the workspace and 25 crates).
- Outside the crate, 63 files and 247 lines name a `Kind` variant. Most build addresses (`child(Kind::Role, …)`,
  `root(Kind::Host, …)`), read a segment (`get(Kind::Project)`), or branch on `address.kind()`.
- The matches checked outside the crate end in a wildcard arm (not every one was checked). Examples: `crates/flotilla-daemon/src/event_relay.rs:26`,
  `crates/flotilla-engine-messages/src/view.rs:192`, `crates/flotilla-resources/src/address.rs:271`. The exhaustive
  match is `record_name`, inside the crate.
- Nothing outside the crate parses a kind token (`parse::<Kind>` appears only in `lenient.rs`).

The uses that matter for the shared producer side type a subject's kind:

- `crates/flotilla-schema/src/descriptor.rs:233`: `Subject { kind: Option<flotilla_address::Kind>, field }`, a
  table's subject (#4182, binnacle#422).
- `crates/flotilla-schema/src/layout.rs:232, 239`: `Layout::subject(kind: Kind, …)`, `named_by_address(kind)`.
- `crates/flotilla-schema/src/frictionless.rs:11`: `declare_subject(Option<Kind>, …)`.
- `crates/flotilla-schema/src/lib.rs:105`: re-exports `Kind as AddressKind`.
- `crates/flotilla-schema-derive/src/structs.rs:188` and `src/verb.rs:169-180`: the derives emit
  `AddressKind::<Variant>` and `::flotilla_verbs::Kind::<Variant>` from a snake-case kind name.
- `crates/flotilla-verbs/src/declaration.rs:72, 109`: `ParamType::Subject(Kind)` and `subject: Kind`.
- `crates/flotilla-verbs/src/registry.rs:25`: `Duplicate::Subject(Kind)`.
- `crates/flotilla-verbs/src/subject.rs:12`: `SubjectTable { kind: Kind, … }` (#4355, `6289f3aca`).

On the wire every one of these is the token from `Kind::as_str`. For example, a schema's subject is
`{"field": "address", "kind": "cr"}` (`crates/flotilla-daemon/src/server/http/table_read_tests.rs:470`).

### rigging

- No rigging crate depends on `flotilla-address` (`git grep flotilla-address` on `origin/main` finds nothing).
- `crates/rigging-verbs/src/catalogue.rs:35`: `Verb::subject: String`, "the ADR 0066 address kind the verb acts
  on". `verbs_for(&str)` and `default_for(&str)` match by string; `result_subject` and subject parameter types are
  strings too. `wire.rs:18, 50` carry subjects as address strings. (rigging-verbs landed in `1f66285`, #77.)
- `crates/rigging-condition/src/check.rs:90, 169`: an `address` field type whose literal check is a hook,
  `Schema::validate_addresses(Fn(&str) -> Result<(), String>)`. `eval.rs:208` defines `under` on canonical text
  alone. Its corpus stands in for flotilla's check with a format-only rule
  (`corpus/README.md:42-45`): `/`-separated `kind:value` segments, the kind a lowercase letter then lowercase
  letters, digits and `-`, the value non-empty.

### binnacle

- No binnacle crate depends on `flotilla-address`.
- `crates/binnacle-described/src/message.rs:105`: `Subject::kind: Option<String>`.
- `crates/binnacle-described/src/message.rs:113`: `address_kind(&str) -> Option<&str>`, the text before the first
  `:` of the last segment (`4c0c08f`, binnacle#422). `source.rs:733` uses it for a row's kind in a mixed table.
- `crates/binnacle-described/src/listing.rs:20`: `ListedKind::kind: String`.
- So binnacle already reads `surface:<id>` or `publication:<id>` without change (the porthole research says the
  same, line 41-43).

**A gap:** for an artifact address, `…/artifact:review-round/of:<subject>`, binnacle's `address_kind` answers
`of`, while flotilla's `Address::kind()` answers `artifact` (`address.rs`, `segments` excludes `of`). No flotilla
table found here has artifact subjects, so nothing breaks today. The shared rule must say that `of` is not a kind.

## Which rules are protocol and which are flotilla's

Protocol: rules every publisher and client must share, because clients read addresses without knowing who made
them.

- An address is one or more `kind:value` segments joined by `/` (ADR 0066 §4).
- Each value is percent-encoded canonically: only `A-Z a-z 0-9 - . _ ~` bare, every other byte escaped, uppercase
  hex. So a value never holds a bare `/` or `:`, and one address has one spelling (`encoding.rs`).
- Values are non-empty (`validate_value`).
- The kind token's syntax. flotilla never states it: tokens are whatever `as_str` returns. rigging-condition's
  corpus rule (lowercase letter, then lowercase letters, digits, `-`) fits all 20 and should become the rule.
- An address's kind is its last segment's kind (binnacle `address_kind`, flotilla `Address::kind`).
- `of` is a reserved token, not a kind. Either it stays artifact-only and clients skip it when reading a kind, or
  the protocol defines it as "a trailing subject segment" any kind may take. Today only flotilla's `artifact` uses it.
- "Under" is a prefix on segment boundaries: `X = P` or `X` starts with `P/`. The stored range query
  `= P OR (>= P/ AND < P0)` follows from the encoding (`Address::is_under`, `descendant_bounds`;
  rigging-condition `eval.rs:208`).
- Canonical text parses with no lookups, and identity, order and hashing are the canonical text's.
- Rows carry addresses, not URLs, sockets or tokens (standing direction on rigging#82).

flotilla's: rules about flotilla's own things.

- The 20 kinds and their tokens.
- `may_follow`: which kind may start an address or follow which.
- Per-kind value rules: numbers, SHAs, forge ids, lowercase usage.
- Forges: `ForgeKind`, case rules, the reserved `github` id, `repo` built only through its forge.
- Artifacts: `of` after `artifact` only, no artifacts under a host's role.
- Lenient input (`resolve`) and completion (`complete`).
- `record_name` and `message_record_name`.
- Namespace-relative meaning of flotilla's own objects (ADR 0066 §2).
- The old leaf condition and template grammar (`condition.rs`). rigging-condition is the shared condition
  language; it needs only the address hook.

## What an open kind type would need

For porthole to name `surface` and Tender to name `publication`, while flotilla keeps its checks:

1. **A kind token anyone can make.** For example `Kind` as a validated token: a newtype over `&'static str` for
   declared constants, or over `Cow<'static, str>` for kinds read off the wire. A `&'static str` newtype with
   derived `PartialEq`/`Eq` can still be matched as a constant pattern; a `Cow` cannot. Publishers declare their
   kinds as constants (`const SURFACE: Kind = Kind::new("surface")`).
2. **An address type that checks the format only.** Segments over the open token, canonical encoding,
   `kind`, `name`, `get`, `parent`, `is_under`, `descendant_bounds`, serde as text, identity by canonical text.
   This is most of `address.rs` and all of `encoding.rs`, minus the calls to flotilla's rules.
3. **A grammar hook.** Something like a trait `Grammar { fn check(&self, parent: Option<&Segment>, kind: &Kind,
   value: &str) -> Result<(), Error> }`, used when building and parsing. flotilla's implementation is today's
   `may_follow`, `validate_value` and the artifact and repo rules. A publisher with no rules passes a permissive
   one. This matches how rigging-condition already takes `validate_addresses`.
4. **Errors that carry the token, not the enum.** `Error::Shape { kind, parent }` and `InvalidValue { kind, … }`
   hold the open kind.
5. **The subject-typed APIs take the open kind.** `Subject::kind`, `Layout::subject`, `named_by_address`,
   `ParamType::Subject`, `SubjectTable::kind`, and the derives' kind attribute. The wire does not change: it is
   already the token string.
6. **flotilla keeps a typed view.** Its enum can stay as flotilla's own type, with `as_str` and a conversion to
   and from the open token (unknown tokens are not flotilla kinds). The 247 variant references stay as they are, or
   become constants. Where flotilla parses stored data it keeps refusing unknown kinds by using its grammar, so
   ADR 0066's "unknown kind fails the parse" still holds for flotilla's stored addresses.

The standing direction on rigging#82 is that shared code moves and the old copy goes. So the format layer (items
1-4) would move to a rigging crate, and `flotilla-address` would keep the grammar and build on it, rather than
both repos carrying an encoder and parser.

## What the move to rigging drags along

- `flotilla-address`'s dependencies are `serde`, `serde_json` and `sha2`, plus `hegeltest` for tests
  (`crates/flotilla-address/Cargo.toml`). rigging's workspace already has all of these (`Cargo.toml` lines 28, 34,
  35).
- The format layer needs only `serde`. `sha2` is used only by `record.rs`; `serde_json` only by `condition.rs`'s
  quoting. Both stay with flotilla.
- The `[target…]` blocks in that `Cargo.toml` are feature anchors for flotilla's build-graph check
  (`ci/build-graph/check.py`). They do not move.
- Tests: `tests.rs` (776 lines) mixes format round-trips with flotilla grammar cases from ADR 0066's appendix.
  The round-trip and encoding property tests would move; the grammar cases stay.
- flotilla's switch touches the schema, schema-derive and verbs crates (subject typing), and every crate that
  matches on `address.kind()` if the enum is replaced rather than kept as a view.

## Open questions for later tickets

- Is `of` a protocol-level trailing subject segment, or flotilla's alone? Either way, binnacle's `address_kind`
  needs to agree with flotilla on artifact addresses.
- How is a Tender publication named as an address? `PublicationId` is a `scope` plus a `name`
  (`crates/tender-types/src/lib.rs:70`), so `publication:<…>` is either one encoded value or two segments. That
  belongs with Tender's publications table (rigging#87).
- Kind tokens from different services can collide (`session`, `host`). Who owns a token, and how a client
  finds the publisher for a kind, are rigging#86 and rigging#88.
