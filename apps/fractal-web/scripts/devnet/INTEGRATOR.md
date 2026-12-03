# Web integration and main follower

`integrator.py` selects Fractal Web and Fractal UI pull requests from
`compoundingtech/fractal`, integrates them in a disposable clone, materializes
locked megarepo members, and publishes an immutable build through Devnet.
`follow.sh` fast-forwards a separate main clone every five minutes, materializes
members with the effect-utils revision from `flake.lock`, and installs changed
workspace dependencies in the web shell. Both scripts write JSONL operational
logs. The follower includes failed install output in its log.

The integrator resolves web/genie dev shells **only from its trusted, pinned main
launcher checkout**, never from the candidate's flake. Candidate shell definitions
and flake inputs are not evaluated on the host. All hooks, generators, installs,
and application builds run inside bubblewrap. A candidate that needs a new
toolchain builds with the old pinned main toolchain until that change is merged
and the launcher pin is updated. `build-receipt.json` records `devShell.source`,
SHA256 pairs for `flake.nix` and `flake.lock`, `candidateDiffers`, and an explicit
toolchain-mismatch note. This divergence is informational, not a fallback to
candidate evaluation.
Symlink, missing, and non-regular candidate flake files are recorded by type with
no candidate digest; receipt collection never follows their targets. The megarepo
materializer is also realized from the trusted launcher's effect-utils pin, not
from the candidate lock. Its member operations still execute inside bubblewrap.
The operator home is a private, execute-only, read-only tmpfs ancestor: nested
candidate/cache mounts remain usable, but listing that home or restoring its read
permission is denied. The candidate's own `HOME` is a separate empty scratch home.
The trusted hook publishes `.devenv/pnpm-source-inputs` before
`pnpm install --prefer-offline --frozen-lockfile`. The generated-metadata cache
includes `pnpm-source-inputs.json`; the sandbox policy version invalidates old
dependency caches when adopting this boundary.

## Integrator inputs

Variables below are required unless marked conditional. Paths identify
deployment-owned resources; scripts do not provision deployments or credentials.

| Environment variable | Value |
| --- | --- |
| `FRACTAL_INTEGRATOR_STATE_ROOT` | Existing state root; logs and caches remain under `live/` and recorded stack clones under `clones/` |
| `FRACTAL_INTEGRATOR_CLONE` | Disposable integration clone; the script resets this clone |
| `FRACTAL_INTEGRATOR_PROD_ROOT` | Immutable production builds, including the `current` symlink |
| `FRACTAL_INTEGRATOR_PURPOSE` | Devnet purpose for the production service |
| `FRACTAL_INTEGRATOR_SOURCE_CLONE` | Local source clone used when initializing the integration clone |
| `FRACTAL_INTEGRATOR_PRIVATE_OVERLAY` | Deployment-owned private web overlay directory |
| `FRACTAL_INTEGRATOR_VENDOR` | Deployment-owned web vendor directory |
| `FRACTAL_INTEGRATOR_BUILD_SCRIPT` | Existing build-and-swap shell script; receives clone, revision and build name |
| `FRACTAL_INTEGRATOR_PRIORITY_JSON` | Ordered JSON array of required PR numbers; `[]` explicitly selects none |
| `FRACTAL_INTEGRATOR_TRUST_MODE` | Required: `authors` or `collaborator-permission`; no default |
| `FRACTAL_INTEGRATOR_TRUSTED_AUTHORS` | Conditional: explicit JSON array of trusted GitHub logins, required in `authors` mode; no built-in authors |
| `FRACTAL_INTEGRATOR_SELECTION_BUDGET_SECONDS` | Optional positive finite seconds for the entire selection phase, including permission checks and required-PR queries; defaults to `60` |
| `FRACTAL_INTEGRATOR_GIT_USER_NAME` | Optional launcher-owned local commit name; defaults to `Fractal live-r3 integrator` |
| `FRACTAL_INTEGRATOR_GIT_USER_EMAIL` | Optional launcher-owned local commit email; defaults to `live-r3@fractal-integrator.invalid` |
| `FRACTAL_INTEGRATOR_SANDBOX` | Required: `bwrap`; no default or unsandboxed fallback |
| `FRACTAL_INTEGRATOR_SANDBOX_STATE_ROOT` | Absolute, deployment-owned bootstrap scratch directory outside candidate clones and snapshots; `nix-bootstrap-cache/` retains trusted Nix fetcher metadata across isolated bootstrap HOMEs and must be disjoint from candidate worktrees and the pnpm store |
| `FRACTAL_INTEGRATOR_PNPM_STORE` | Absolute, dedicated writable pnpm package cache outside candidate clones; must contain no credentials |

The launcher fails closed with `RuntimeError` if the resolved bootstrap cache
and pnpm store paths overlap, or if the resolved cache and candidate worktree
paths overlap: neither may contain the other, and equal paths are refused.
These checks prevent candidate-writable mounts from exposing the trusted cache.
Candidate worktree overlap is checked before any sandbox tool bootstrap or
trusted package realization, including on cold invocations and when the cache
path is a symlink into the worktree. CLI execution and `--check-config --worktree`
pass the worktree to `validate_configuration`; the integrator passes its configured
candidate clone (including the dry-run clone), and `build-and-swap.sh` passes
`SOURCE` before creating worktrees. Direct `run` and `run_package` calls check
their worktree before tool or package realization. A standalone `--check-config`
without `--worktree` validates only deployment configuration: no candidate path
is known. `tools` and `realize_megarepo` are trusted bootstrap primitives; callers
with a candidate path must validate it first. The capacity precheck uses no
persistent cache or candidate filesystem access.

The configured package store is mounted only in candidate children at
`/sandbox/pnpm-store`; trusted install invocations pass that path with pnpm's
explicit `--store-dir` option. Runtime store variables are child-only, never
exported into the integrator, follower, trusted Nix realization, or ordinary
developer builds. The store is shared between untrusted candidates and must
never be configured as a trusted build's store. Existing install receipts are
invalidated when the install policy changes. If an obsolete project-local CAS is
present, the frozen install first discards that generated `node_modules` tree
inside bubblewrap; pnpm's already-up-to-date fast path cannot retain the old store.
The immutable dependency cache
remains in the `bwrap-v1` namespace and copies installed packages, not the external
content-addressed package store.

Run `python3 -I apps/fractal-web/scripts/devnet/integrator.py` for the five-minute
loop, or append `--once` for one tick. `--dry-run` additionally requires
`FRACTAL_DRY_RUN_CLONE`; it merges and regenerates dependencies without building
or swapping production. A dry run still mutates its disposable clone and caches.

Existing state names remain unchanged: `live-r3.jsonl`, `live-r3-drop.json`,
`live-r3.lock`, `live-r3-required-stack.json`, pin/state/tree caches and
`<clone-name>-members-key.json`. Keep the integration clone basename unchanged
when adopting the script to reuse the existing member key. The production build
helper and generated launchers remain deployment-owned inputs, not replacements
for the separate launcher scripts.

Failure attribution builds each probe in a fresh temporary
`live-r3-probe-*` namespace under `FRACTAL_BUILD_ROOT`. Probe outputs are removed
after the helper returns; empty snapshot namespaces are also removed, without
deleting leftover snapshots that might still hold leases. Relative build and
snapshot roots are resolved against the helper's working directory (`SCRIPT_DIR`),
not the integrator process's starting directory. Existing outputs are
never reused: ignored private/vendor overlays can change without changing the
commit, and a raw build receipt can exist before host validation finishes.
A probe passes only when the full build-and-validation helper exits successfully.
Once a failing prefix is found, the integrator ejects that PR and reintegrates
later accepted heads before rebuilding.
Tree-cache identities include the integrator version, so upgrading the attribution
logic does not replay an older unattributed failure.

The public development gateway accepts explicit edge configuration:
`webfractalGateway({ edgeHost: 'preview.example.test', edgeAliases: ['alias.example.test'] })`.
Without these options it admits direct loopback requests only. Custom listeners can use
`devAdmission({ edgeHost, edgeAliases, port })` from `server/devAdmission.mts`, where
`port()` returns the actual bound port or `undefined` before binding, and pass the
predicate as `edge` to `edgeOrTailnetAdmission`. Both paths require a loopback peer
and the actual listener Host port. Edge traffic requires an exact configured forwarded
host, HTTPS forwarded protocol and IPv4 listener Host. Any Origin must match that
particular forwarded host; upgrades also accept the IPv4 listener Origin normalized
by the trusted proxy, but cannot omit Origin. Caller credentials, duplicated authority
headers, unsupported forwarded metadata, cross-site fetch metadata and non-origin-form
targets are rejected. This policy does not authenticate local proxy processes.

Deployment overlays can import `edgeOrTailnetAdmission` from `server/host.mts` and
pass their existing edge admission as `edge`. With `origin: undefined`, it returns
that exact policy. With a published HTTPS origin and a nonempty login allowlist,
the canonical Host uses `tailnetAdmission`; other requests retain the edge policy
only if they have neither Tailscale identity headers nor equal Host and
X-Forwarded-Host. The latter rejects anonymous/tagged Serve traffic too: the HTTP
proxy overwrites X-Forwarded-Host with its incoming Host, whereas Devnet sends a
loopback Host and a distinct external forwarded host. See
[Tailscale v1.102.3 proxy implementation](https://github.com/tailscale/tailscale/blob/v1.102.3/ipn/ipnlocal/serve.go#L978-L987)
and [forwarded/identity headers](https://github.com/tailscale/tailscale/blob/v1.102.3/ipn/ipnlocal/serve.go#L1074-L1112).
Keep the listener loopback-only and preserve these headers between Serve and
the app. Local processes can forge proxy headers, the same trust assumption as
the Hub. The old edge URL retains its existing access policy.

Browser sending uses a separate 30-day revocable device grant per browser, never
the publisher's read-only bearer. `startHost` enables the cookie-only pairing
endpoints automatically. Custom deployment overlays must pass
`pairing: { admit: tailnetAdmission({ origin, logins, listener }) }` to the web
server or middleware in addition to their general admission policy. The pairing
admission must require the personal login allowlist, even if the read-only app
also has an edge URL. Keep `WF_TAILNET_LOGINS` restricted to personal account
logins; tagged infrastructure is not an approved browser device.
The compose control requests approval in Fractal and shows the matching display
code. Request secrets and device credentials are held exclusively in HttpOnly,
Secure, SameSite=Strict cookies. Forgetting revokes the current device before
clearing its cookie. HTTP and WebSocket gateway requests use that device's
bearer when present and otherwise retain the read-only publisher bearer.
The daemon seals the browser grant to `read.projections`, `read.declarations`,
`read.glasses`, `read.arrangements`, `terminal.read`, and `control.messages`.
Raw daemon `pairing` and `pairings` routes are never forwarded from HTTP or
WebSocket browsers; only the publisher wrapper may call them. Encoded routes
are decoded once, namespace exclusions are case-insensitive, and ambiguous paths
are refused before routing.
Status validates an existing browser credential with the daemon; revoked or
expired credentials are cleared and must pair again. A send authorization
refusal rechecks status and restores the pairing prompt without dropping drafts.
Approve only after
comparing the code in Fractal with the browser being used: labels and login
names are display metadata, not proof of who initiated the request.

## Trust boundary

Only same-repository PR heads are eligible: `isCrossRepository` must be false
and the head owner must match the canonical `compoundingtech/fractal` owner.
Fork heads are never eligible. Deployment owners must choose a trust mode:
`FRACTAL_INTEGRATOR_TRUST_MODE=authors` requires author membership in
`FRACTAL_INTEGRATOR_TRUSTED_AUTHORS`; `[]` explicitly trusts no authors.
`FRACTAL_INTEGRATOR_TRUST_MODE=collaborator-permission` instead requires GitHub
repository `write`, `maintain` or `admin` permission, queried once per author per
tick. API failures and read-only permissions are untrusted. This mode does not
require an author allowlist. Missing or unknown trust modes fail before a tick.
Rejected PRs log `fork-head` or `untrusted-author`, including required PRs.
After fetching, a moved head logs `head-moved`; merges use only the exact selected
and verified SHA. Recorded semantic stacks cannot restore rejected or moved heads.

## Bounded selection and PR file cache

Fractal Web 2 uses `live/metadata-cache/pr-files/<digest>.json` to cache complete
PR path lists. The digest covers the PR number, selected `headRefOid` and
`baseRefOid`. A base move or retarget invalidates the entry even if the head is
unchanged. Trust and collaborator permission are still checked on every tick;
the cache does not preserve admission decisions or skip unchanged PRs.

Cache misses first request the small GraphQL path list; when its count differs
from GitHub's `changedFiles`, they fetch every REST file page. The final unique
path count must match. A subsequent metadata query fences the head, base and count
before an atomic cache write. Failed, truncated or changing responses are never
cached. Both GitHub file connections cap results at 3000 files. Larger PRs are
skipped fail-closed without fetching files (`fetchedFiles: 0`); any other incomplete
list is also skipped without caching. Both the tick log and selection receipt
record `reason: "files-incomplete"`, `changedFiles` and `fetchedFiles` for that PR.
Other PRs continue through selection. These exclusions may remove previously
integrated PRs that the old script admitted from a truncated list.
Hits need no per-PR files or fence API call: the current tick's metadata snapshot
selects the exact cached identity.

The default total selection budget is 60 seconds, not 60 seconds per API call.
Each selection API subprocess receives at most the remaining budget. Expiration
records `build: "skipped"`, `reason: "selection-deadline"`,
`selectionFailure: true` and `selectionComplete: false` in the tick JSONL, before
any clone mutation, build or activation. The served build stays selected and the
next tick retries normally. Observers and alerts must count this explicit outcome
as a **selection failure**, not a snapshot/build failure. Ordinary upstream API
errors retain their error/detail diagnostics.

A cold cache can require several ticks to fill under the budget; completed entries
survive a deadline, while the unfinished PR entry does not. Advancing the base
invalidates file lists, so frequent base changes can still exhaust a small budget.
Deployment owners can raise the budget with
`FRACTAL_INTEGRATOR_SELECTION_BUDGET_SECONDS`. Deployments with consecutive
selection-failure rollback gates must pre-populate the cache or explicitly allow
a measured larger startup budget before enforcing 60 seconds; cold-cache
deadlines must not accidentally consume the rollout failure allowance.
No production setting is changed by checking out these scripts. Cache files
contain public metadata only. Production state, credentials and the private
overlay remain outside the repository.

## Publication recovery and retention

Cached successful artifacts under `<prod-root>/builds/<sha>` remain publishable
after an activation failure: the integrator reselects the artifact and retries
publication without rebuilding. An unchanged candidate is not considered served
until the published edge reports that exact revision. Reduced-stack cache entries
record the SHA that actually built successfully, including the ejected PR result.

Activation uses `devnet up --replace` so a serving generation stays published
until its replacement is Ready and the edge cuts over. A previous registration
is stopped first only when Devnet status positively reports it is not running
or its lifecycle is starting/terminal. Missing or failed observations never
authorize stopping a server; Devnet decides whether replacement can proceed.
After a nonzero replacement exit, the integrator verifies the published candidate
build identity; neither the exit code nor stderr text establishes whether the
switch committed. If the candidate serves, activation succeeds and the tick
records the last 4000 stderr characters in `replaceWarning` (or the command error
if stderr is empty). The current pointer is preserved and normal retention runs.
Otherwise Devnet owns server recovery. The integrator restores the previous build
pointer only if the edge confirms that previous revision serves; an inconclusive
observation leaves the pointer unchanged. Neither generation is stopped or
relaunched, and the original error is propagated with the last 4000 diagnostic
characters in the tick's `detail`. `ReplacementRecoveryRequired` remains a Devnet
recovery diagnostic, not a success/failure discriminator; the integrator never runs
`--abandon-replace`. If replacement exits successfully but subsequent publication
verification fails, the integrator stops the new server and relaunches the previous
build as before.

After confirmed activation, the integrator keeps the current build and one previous
rollback build and deletes older build directories. `integrator-activation.json`
under the production root preserves the confirmed current/previous pair across
unchanged ticks and restarts. Failed activation does not prune builds.
The deployment-owned build helper must leave build cleanup to the integrator;
it must not prune artifacts before publication or remove the rollback target.

## Build helper inputs and snapshot I/O

Set `FRACTAL_INTEGRATOR_BUILD_SCRIPT` to this directory's `build-and-swap.sh`.
The helper takes `SOURCE_DIR SHA NAME` arguments and requires:

| Environment variable | Value |
| --- | --- |
| `FRACTAL_BUILD_ROOT` | Deployment-owned parent of per-name production directories (`<root>/<name>/builds/<sha>`) |
| `FRACTAL_BUILD_SNAPSHOT_ROOT` | Deployment-owned snapshot parent under the repository store's `worktrees/` directory, outside the source clone |
| `FRACTAL_DEP_CACHE` | Dedicated immutable dependency cache outside the mutable source clone, on the snapshot filesystem |

All three root inputs are canonicalized against the caller's directory before the helper
changes into a snapshot, so relative roots retain their original meaning.

The helper creates detached worktrees at `<snapshot-root>/<name>/<sha>-<pid>`.
Each run holds an exclusive `<snapshot>.lock` flock for its snapshot's lifetime.
Reclamation removes a matching revision/PID snapshot only after acquiring that
snapshot's lock non-blocking, so runs with different build roots can safely share
the snapshot namespace. Host Git remains the deployment's PATH Git, including its
worktree-location policy. The source clone need not share the snapshot filesystem;
the immutable dependency cache must share it.
Finish and stale reclamation restore owner access on private snapshot directory
inodes before removing the worktree: source-input publication can seal directories
inside an otherwise writable snapshot. Cleanup accepts only a direct revision/PID
child of the canonical snapshot namespace and never traverses symlinks. It does
not chmod regular files, whose inodes may be hardlinked to the immutable cache.

`dependency_cache.py` first computes the original public digest by hashing each
relative path followed by its bytes, in this exact order: `pnpm-lock.yaml`,
`pnpm-workspace.yaml`, `megarepo.kdl`, `megarepo.lock`, `pnpm-source-inputs.json`.
The generation key is `sha256("fractal-dependency-key-v3\0" + public_hex +
"\0" + private_hex + "\0" + installed_hex)` (UTF-8 text, literal NUL separators).
The public five-file digest remains the first component. Public/private source
digests provide early invalidation; the **installed-tree stat fingerprint is the
authoritative ordinary-staleness guard**, including installs configured through
workspace overrides or other input formats not traversed by manifest inspection.
The private digest conservatively hashes **every source file** beneath
`apps/fractal-web/private` and `apps/fractal-web/vendor`, not a filename allowlist.
Arbitrary lifecycle scripts can read non-manifest files, so a minimal static
install closure is not reliable. Even unrelated private source changes invalidate
the cache. Directory exclusions are only `node_modules` (installed output, which
must not recursively key itself) and `.git` (VCS bookkeeping, not package source).
Build/dist/cache outputs are included: no evidence establishes a safe exclusion.
If the build writes such paths inside an overlay, that change invalidates the next
key. Adding a future output exclusion requires proving/asserting that no generation
inventory entry can capture dependencies beneath the excluded path.
Package manifests in these trees recursively add all source files of their
`file:`, `link:` and `workspace:` dependencies, including packages outside the
overlay but inside the source clone. Workspace names must resolve to exactly one
source package manifest. Missing/ambiguous local packages, malformed manifests,
and inputs escaping the source clone fail closed. Source symlinks contribute their
literal target plus in-clone target contents; overlay roots cannot be symlinks.
All collected entries are sorted by source-clone-relative path. Each contributes
`file`/`link` bytes, one byte of executable mode bits (zero for links), an 8-byte
big-endian path length, UTF-8 relative path, 8-byte big-endian content length, then
exact content/target bytes. Empty overlays produce SHA256 of empty bytes. Private
source contents are never committed; only the derived key enters deployment state.

The installed fingerprint inventories exactly the non-overlapping `node_modules`
trees that population copies, using one shared root-selection function. It hashes
compact JSON (`separators=(",", ":")`, default ASCII escaping) of a path-sorted list
of tuples: source-relative path, `S_IFMT(mode)`, size, `mtime_ns`, `S_IMODE(mode)`,
and literal symlink target (null for non-links), including root directories.
It performs stat/lstat/readlink only, not payload reads, and excludes inode/nlink
so incidental source hardlinks do not invalidate it. Unchanged installed metadata
keeps the key; ordinary reinstallation changing bytes changes mtimes/sizes and
therefore the key. This is not a content proof against hostile same-UID edits that
restore all metadata; the sandbox boundary remains required for hostile code.
Population checks the source key before copying, after copying, and after sealing/
prune waits immediately before publication. Drift discards staging rather than
publishing a generation selected from a stale fingerprint.
The sandbox helper uses `<FRACTAL_DEP_CACHE>/bwrap-v1` as this effective cache root.
`candidate_sandbox.py --print-policy` exposes the shared policy namespace without
requiring deployment configuration. Generation basenames retain the parent's v3
public/private/installed-tree key; the child-only namespace prevents pre-sandbox
layout reuse.
Under an exclusive `<cache>/.cache.lock`, initial population copies installed
dependency trees from the mutable clone into a staging directory and atomically
renames it into place. Source-to-cache copying never hardlinks mutable source files.
Publication removes all write bits from regular files and directories, records
per-file integrity metadata and hashes in schema-1 `.files.json`, and fully
verifies SHA256 before selection.
Clean reuse checks file inventory, size, mode, mtime_ns, inode identity and link-count
sanity without rereading all dependency contents. A metadata mismatch triggers a
full diagnostic rehash, exclusive-lease retirement, and source-based rebuild, never
in-place repair. Snapshot directories are independently writable; dependency file
inodes remain read-only. These mode bits stop accidental writes, **not hostile code
running as the same UID**; the sandbox PR supplies the hostile-code boundary.
`.fractal-dep-key` and `.node-modules.json` identify the key and safe source-relative
dependency directories; mismatched markers or escaping inventories fail closed.
Workspace symlinks are normalized in staging to clone-independent relative topology:
an absolute link into clone A's `packages/` becomes a relative workspace link, so
the same-key generation reused by clone B cannot retain A's mutable path.
Published generations with incompatible integrity metadata or absolute/escaping
links require a fresh cache root. The v3 key intentionally does not select earlier
key formats; no generation is migrated in place.
These directories are disposable copies of the clone's installed dependencies;
a fresh population rebuilds their contents from that source, not application data.

`.selection.json` outside the generations records the selected current and previous
generation. Reusing an older generation updates selection lineage without mutating it.
The helper takes a shared generation `.lease` before releasing the cache lock and
holds that lease through preparation, build and snapshot cleanup. Before publishing
a new generation, pruning holds the cache lock and waits for an exclusive lease on
each obsolete generation; running builds release leases without reacquiring the
cache lock. This preserves current plus the previously selected generation and never
deletes one in use. A new dependency selection can therefore wait for an older build.
Under that exclusive lease, pruning removes selection references and atomically
renames the obsolete directory into `<cache>/.garbage/` before recursive deletion.
The exclusive owner temporarily enables writing on the generation root for Linux
cross-parent rename; no active snapshot can still hold its lease. Only retired
garbage directories are subsequently made writable for deletion; dependency file
modes are never changed during cleanup.
Garbage is never a selectable or verified generation and does not count toward
retention. Each root-lock owner opportunistically removes leftover garbage without
reading its markers; interrupted or partial deletion cannot poison later selection.

`prepare-dependencies.py SOURCE_DIR SNAPSHOT_DIR MANIFEST_PATH GENERATION KEY`
checks the source's combined public/private key and generation marker before linking. It copies
the private/vendor overlay, hardlinks installed files from the immutable generation,
and redirects workspace symlinks using their original clone-relative locations,
not the cache parent. An `EXDEV` hardlink failure emits an immediate warning before
copying; the final warning and `dependencyFiles.linked` / `dependencyFiles.copied`
manifest/receipt fields count actual hardlinks and fallback copies.
`dependencyKey` in the manifest and receipt identifies the selected generation.
After all dependency trees are copied, every dependency symlink must resolve beneath
the pinned snapshot or selected generation. A workspace ancestor that redirects a
link outside those roots fails the build, even when the stored link itself is relative.
Production state, manifests, snapshots, private overlay and credentials remain
deployment-owned. The helper stages `current`; it never prunes immutable builds
or publishes Devnet. The integrator alone prunes current plus one rollback build
after the published edge confirms activation.

The EXIT trap changes to the stable build root (or `/`) before removing any
snapshot. Deployment command wrappers can require a valid cwd even for absolute
arguments. Recoverable temporary-file, snapshot/lock removal and log-append
failures emit warnings without turning a successful build into a failed tick;
warnings available before the JSONL append appear in `cleanupWarnings`. A failed
log append is necessarily stderr-only. Failed-build rollback failure or inability
to enter any stable cwd remains an error because cleanup cannot establish safe
state. Artifact/current-pointer validation remains a hard build failure.
Failed-build cleanup deletes the new artifact only after verifying that neither
`current` nor `current-sha` selects it and rollback did not fail. Failed rollback,
an unresolved pointer or a still-selected revision preserves the artifact, emits
an unsafe-state warning, records `rollback-failed`/`rollback-inconsistent`, and
exits nonzero. Retaining a failed-but-selected directory is safer than creating a
dangling production pointer; operator recovery must reconcile that state.

The helper uses `gate-slot` admission by default; `FRACTAL_BUILD_ADMISSION=fallback`
explicitly reuses a caller's admission timeout and builds with `nice -n 19`.
The deployment supplies Git, GNU coreutils, `flock`, Python and the private
build entry point. Node comes from the trusted launcher's web shell inside the sandbox.
These scripts do not provision the private build code.

During an operator-approved cache rollout, any `snapshot-failed` or `build-failed`
tick, or a first built tick above 400 MB of process `write_bytes`, requires reverting
to the deployment's copy-mode helpers. This is an operator rollback criterion,
not an automatic fallback that hides a failed immutable-cache build.

## Tick observability

Every tick reads `servedSha` from `/build-identity.json` (`rev`) at the published `devnet url <purpose> --remote` edge.
`current` requires no `error`, a non-null `sha`, and equality with `servedSha`, not a disk build.
A failed lookup/fetch/identity decode sets `servedSha=null`, `current=false`, and a short `servedError`; lock-held ticks are false. Precheck capacity refusals instead leave freshness unknown (`current=null`).
The `--local` probe records `localServedSha`/`localServedError` for diagnostics only; it never determines `current`.
`build` is `built`, `skipped`, `failed`, `capacity-refused`, or `dry-run`; it is not a freshness signal. Older capacity-refusal rows used `error`.
Skipped `reason` is `unchanged`, `lock-held`, `selection-deadline`, or `known-built-tree`/`known-failed-tree`.
Dry-run `reason` is `merged-and-regenerated-no-build-no-swap`; ordinary errors retain `build=failed`.
Agent-nix capacity refusal (exit 75, `EX_TEMPFAIL`) records
`build: "capacity-refused"`, `reason: "capacity-refused"`, `retryable: true` and an
`error` explaining that the previous build is retained. This is host pressure,
not a candidate build failure. A refused precheck still observes `servedSha`
and `localServedSha`, but leaves `sha`, `main` and `current` null because no
candidate was selected. In-build refusals retain the factual `current` computed
by served observation. Consumers must not count either form as a failed build
or a freshness transition; legacy `build: "error"` rows with
`reason: "capacity-refused"` have the same capacity meaning.
The sandbox CLI preserves 75 through the build helper; integrator-side nix
exceptions and refused attribution probes take the same retryable capacity path.
A refused candidate never enters the failed-tree cache or starts attribution;
a refused probe aborts attribution without caching the tree or ejecting a PR.
Failure-cache writes and tentative PR ejections are also withheld if the reduced
candidate rebuild is refused after attribution.
The next tick retries the same tree after capacity becomes available. No build
pointer or served process is changed by these refusals. Observers must distinguish
this retryable tick error from a reproducible candidate build failure.
Observability alerts when the last `current=true` timestamp is over 24 hours old, or no tick arrives for 30 minutes.

## Follower inputs

Set `FRACTAL_FOLLOW_CLONE` to a dedicated main clone and `FRACTAL_FOLLOW_LOG` to
its JSONL log path, then run `bash apps/fractal-web/scripts/devnet/follow.sh`.
The follower checks unresolved member directories after every successful
fast-forward (including an unchanged HEAD). It installs after member application
or changes to `pnpm-lock.yaml`, `pnpm-workspace.yaml`, `megarepo.kdl`,
`megarepo.lock`, or `pnpm-source-inputs.json`, using:

```sh
nix develop .#web -c pnpm install --frozen-lockfile --prefer-offline
```

Successful member and install input hashes persist beside the log as
`<log>.members-key` and `<log>.install-key`. Member application also creates
`<log>.install-pending` until installation succeeds. A failed apply or install
therefore retries on later ticks even with unchanged HEAD or after restart;
JSONL records each failure's output. Keep these deployment-owned state files
alongside the log when restarting the follower.
The integrator's installed-input key covers the same five files plus the sandbox
policy and retains `<clone-name>-lockhash`; member-materialization keys include the
same policy. These source-install invalidation keys do not alter generation keys.

The deployment provides GitHub/Git access, Devnet and build credentials, and the
`git`, `gh`, `nix`, `pnpm`, `node`, `curl`, Python and shell tooling needed by the
integrator and its external build helper. The follower needs Git, Nix, Python
and GNU coreutils. Production state, credentials, private overlays and machine
configuration stay outside this repository. Deployment owners review and activate
new script revisions explicitly; committing these scripts does not restart a service.

## Candidate sandbox and residual risks

The trusted launcher realizes bubblewrap, Bash, coreutils, Git and Python from the
`nixpkgs` revision in its own `flake.lock`, not the candidate lock or host PATH.
Linux user namespaces and the pinned tools are required; a configuration or
sandbox failure stops the tick/build without an unsandboxed retry.

Candidate genie/regeneration, member application, pnpm install/lifecycle scripts,
license regeneration, Vite/SSR builds and precompression run in bubblewrap.
The initial environment is an explicit allowlist: PATH, scratch HOME/TMPDIR,
locale, CI, dedicated pnpm cache, candidate-local `MEGAREPO_STORE`, explicit
`SSL_CERT_FILE`/`GIT_SSL_CAINFO`, and disabled global/system Git configuration.
The CA bundle is bound from its resolved file, not a directory whose certificate
symlinks can point outside the sandbox. Dev-shell definitions and hooks execute inside
the boundary; the final command receives the same runtime allowlist plus the
dev-shell PATH. Agent credentials and agent-policy variables are not inherited.

The filesystem exposes only the writable candidate clone/snapshot and dedicated
pnpm cache, read-only `/nix/store`, read-only Git metadata, resolver/CA material,
private `/proc` and `/dev`, and scratch `/tmp`/HOME. Host HOME, SSH agents,
`/run`, agent sockets and the Nix daemon socket are not mounted. Locked
members live beneath `<clone>/.devenv/candidate-members`; snapshots copy only selected
member source trees, excluding Git metadata and node_modules, and rewrite workspace
links locally. Every installed dependency tree comes from the verified immutable
generation, including node_modules beneath the copied member store.
Builds read-only bind every `node_modules` directory, the copied member store and
the pnpm cache, so dependency hardlinks cannot write through via a writable alias.

Build outputs are physically staged inside the snapshot and exposed at the
requested output path only inside bubblewrap. After success, trusted orchestration
accepts only real directories and regular files, rejecting symlinks and special
files before promoting the directory to the production build root.
Candidate commands cannot write production state or activate Devnet. Control-plane
Git/GitHub, admission, receipt checks, publication and retention remain outside.

Host Python steps use `-I` and the trusted launcher's working directory, ignoring
candidate module discovery and Python environment overrides. Trusted sibling
imports explicitly insert only the launcher's script directory. Receipt, HTML,
launch-script and dependency-input reads use no-follow, nonblocking opens and
verify regular descriptors before reading; candidate output is inert data here.
Integration signature version 10 invalidates earlier tick-state signatures.

| Host step | Working directory / input | Boundary |
| --- | --- | --- |
| Sandbox CLI, cache population, dependency preparation, receipt validation and logging | Trusted launcher script directory; absolute candidate paths as data | Isolated Python; no candidate imports. Snapshot directory cleanup never changes hardlinked file modes. |
| Git selection, checkout, merge, add and snapshot removal | Trusted launcher directory; explicit source clone | `host-git.py` ignores ambient config, disables hooks/fsmonitor/external protocol, and accepts only allowlisted inert local keys parsed without includes. Source Git metadata is launcher-owned and read-only in candidate children; candidate attributes cannot introduce a driver. |
| Overlay/member/dependency copies | Trusted Python; confined source/destination paths | Existing destination-ancestor checks reject escapes; source aliases remain confined, overlay symlinks are preserved rather than dereferenced, special files fail closed. No host tar or candidate-directed shell copy. |
| Nix tool realization and environment resolution | Trusted pinned checkout / private bootstrap home | Only pinned trusted flakes, clean environment; never candidate expressions. |
| Node, pnpm, generators, hooks and license scripts | Candidate directory inside bubblewrap only | No host Node/package-loader discovery; child environment is explicit and credential-free. |
| Output publication, chmod and pointer renames | Trusted launcher directory; validated promoted output | Regular-file/directory-only promotion and safe descriptor reads; no output code executes during admission/publication. |

Local Git configuration is safe-opened and parsed as bytes from stdin with
includes disabled, before any repository operation. The allowlist contains only
repository-format/shape flags, origin URL/fetch, branch remote/merge, user identity,
object-format/worktree-config flags, and the integrator's rerere/GC bookkeeping.
Unknown keys fail closed, including executable helpers, URL rewrites, aliases and
protocol/proxy settings. Both common and per-worktree configuration are checked.

Clone preparation preflights both configuration files through that same host-Git
allowlist before resetting the clone or writing launcher settings. All rejected
keys are named together in the tick's `detail` and log; values are not reported.
URL-bearing key subsections are replaced with `<redacted-subsection>` so embedded
userinfo and query credentials cannot enter diagnostics.
No unknown keys are removed, including stale inert GC expiry keys such as
`gc.rerereunresolved`: the operator must reconcile them before retrying.
Failed host-Git commands retain stderr in tick detail even without output capture.
Preparation sets repository-local `user.name` and `user.email` from the launcher
inputs above on every tick. Global Git configuration is never consulted for
commit identity; the reserved-domain default identifies local integration commits.
Identity keys in `config.worktree` are refused even when worktree config is
enabled: their higher precedence must not override the launcher's common identity.

Preparation disables automatic GC and maintenance in the disposable clone
(`gc.auto=0`, `maintenance.auto=false`). Once per day, under the tick lock,
the integrator first prunes loose unreachable objects older than two weeks,
then runs `git repack -d --geometric=2` and `git rerere gc` with 60-day resolved
and 7-day unresolved retention. Pruning first prevents packing expired loose
garbage. Geometric repacking consolidates loose objects
and small packs without routinely rewriting the large base pack; a sufficiently
large accumulated increment can eventually include it. The attempt timestamp
is stored in `live/<clone-name>-git-maintenance.json`. Failures are recorded in
the tick's `maintenanceErrors` and do not fail integration or retry until the
next daily attempt. Expiry settings are command-local, not additional accepted
repository config keys.
Every 30 days (including the first maintenance attempt), after pruning and
before geometric repacking, `git gc --cruft --prune=2.weeks.ago` collects packed
unreachable objects. This deliberately permits a monthly full base-pack rewrite;
recent unreachable objects survive in cruft packs until old enough to expire.
Its separate `live/<clone-name>-git-full-gc.json` attempt stamp also bounds
failed full collections to monthly, with the same nonfatal tick diagnostics.

Before aborting an abandoned merge, `git rerere clear` removes its unresolved
preimages while retaining recorded resolutions. Otherwise repeated conflicts
allocate new numbered preimages on each tick even when their contents match.
This bounds abandoned-cache growth, not the writes needed to record a conflict
the next time it is attempted.

The clone's entire `.git` directory is read-only inside bubblewrap. Linked
snapshots additionally bind their `.git` pointer read-only; the clone mount covers
the actual worktree gitdir and common config, hooks and attributes. Output staging
cannot resolve inside this protected metadata. Real clone and linked-worktree
tests verify overwrite, creation, rename, removal and permission changes fail,
while ordinary candidate writes remain possible.

Genie and builds have a private network namespace. Member fetching, installation
and license regeneration explicitly share the host network for dependency access.
These networked commands can contact public endpoints and host-reachable services,
including loopback: network egress filtering is not provided by this boundary.
The writable package cache is shared across candidates and remains an integrity
and availability surface; no agent credentials may be stored there.

### Known gaps

Only trusted launcher flake evaluation and pinned tool realization occur outside
bubblewrap, with pure evaluation and a clean bootstrap environment. Nix may still
acquire inputs with the deployment account's permissions, which is why candidate
flakes and candidate-selected tool pins must never enter this host-side path.
The Nix daemon realizes trusted tool outputs using its build sandbox. The
candidate never receives its socket, including when the deployment account is a
trusted Nix user.

The production server runtime and follower are not changed by this build boundary.
The deployment still owns private overlay review, production credentials and
runtime service isolation. None of that state belongs in the public repository.
