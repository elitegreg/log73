# Log73

Log73 is an amateur radio contest logger prototype. It uses a React/Rsbuild browser frontend, a Rust/Axum backend, and the Rust desktop app `log73-launcher`.

The current architecture supports multiple logs, multiple radios, browser clients, SQLite storage, and lazy CAT connections created through `radio-cat-rs`.

```text
Browser UI
  -> Rust backend (/api and /ws)
     -> SQLite database
  -> radio websocket URL supplied by the backend (/radiows today)
     -> radio-io library
        -> radio-cat-rs transports and keyers
        -> radios and WSJT-X

`log73-launcher` UI
  -> starts/stops Rust backend process
```

## Current status

Log73 is under active development. Contest definitions are loaded from YAML rule files. Database migrations are not implemented yet; if the development schema changes, delete the local development database and let the backend recreate it.

## Features

- HTTP Basic Auth for the whole app.
- Structured backend logging with `tracing`, configurable by CLI.
- Browser UI served by the Rust backend in production.
- Separate frontend/backend development mode with Rsbuild proxying `/api`, `/ws`, and `/radiows`.
- Multi-log selection and creation.
- Multi-radio selection and creation.
- Per-radio CAT settings:
  - radio driver
  - no transport for dummy radios, TCP host and port, or serial port and baud rate
- Optional per-radio Winkeyer CW keying settings.
- Run and S&P CW function-key labels/messages.
- Selectable UI themes, persisted in browser local storage.
- Lazy radio connections: a CAT connection opens only when a radio websocket uses that radio.
- Reference-counted radio use: when the last user of a radio disconnects, the backend disconnects that radio.
- Per-radio serialized CAT command queue.
- Realtime radio state updates over websocket.
- SQLite-backed QSO storage.
- Offline/pending contact cache in browser local storage.
- Optional client-side radio control through the separate `log73-radio-client` desktop app.

## Authentication

The app can use HTTP Basic Auth.

Login is disabled by default: if either login field is blank, the app is accessible without authentication.
Use **Configure** from the main screen to set a username and password.

When login is enabled, authentication protects the frontend, `/api/*`, `/ws`, and `/radiows`.

Successful Basic Auth verification is cached in memory for 30 minutes (up to 256
entries). Concurrent requests with the same credentials share one verification;
password verification and hashing run outside the async request workers. Changing
the effective username or password clears the cache immediately. Failed passwords
are never cached. Authentication overload returns HTTP 503 with `Retry-After: 1`.
The browser prompt and Radio Client's configured credentials work as before.

## Prerequisites

- Node.js / npm
- Rust toolchain
- A CAT-capable radio or CAT TCP endpoint supported by `radio-cat-rs`

### Linux native build prerequisites

Building the backend or radio client on Linux needs system development
packages for serial-port enumeration (`libudev`), audio output (`alsa`), and
PipeWire. These match the packages installed in CI
(`.github/workflows/backend-test.yml` and `radio-client.yml`):

```bash
sudo apt-get update && sudo apt-get install -y libudev-dev pkg-config libasound-dev libpipewire-0.3-dev
```

`make` runs `scripts/check_linux_native_prereqs.sh` before native build and
test targets. It probes compile-time metadata with `pkg-config`, so a
runtime-only library (for example `libudev.so.1` without `libudev-dev`) is
still reported as missing. On other distributions, install the packages that
provide the `pkg-config` modules `libudev`, `alsa`, and `libpipewire-0.3`.

On a fresh checkout, build the frontend assets before the backend: the
backend embeds `dist/` at compile time (`backend/src/static_assets.rs`), so
run `pnpm run build` (after `pnpm install`) before `cargo build`.

The backend does **not** start or supervise external CAT daemons.

Current `radio-cat-rs` support is driver/profile-driven and model-dependent. For Elecraft K4 CAT, use driver `elecraft-k4` over either TCP or serial transport. The default create-radio selection is the in-memory `dummy` driver with no transport.

Example TCP CAT target:

```bash
127.0.0.1:5002
```

## Quick start: development

Install frontend dependencies:

```bash
pnpm install
```

Start the backend from a source checkout, using the repository data directory:

```bash
cargo run -p log73-backend -- --data-dir ./data
```

By default, the backend binds to:

```text
127.0.0.1:7300
```

Use `--bind` to choose a different listen address:

```bash
cargo run -p log73-backend -- --bind 0.0.0.0:7300
cargo run -p log73-backend -- --bind 127.0.0.1:8080
```

Backend logging defaults to `info` on stdout. You can change the level or write to a file. At `debug` level, incoming request details and selected POST JSON payload summaries are logged, with sensitive HTTP headers redacted, sensitive payload fields redacted, and long payloads truncated:

```bash
cargo run -p log73-backend -- --data-dir ./data --log-level debug
cargo run -p log73-backend -- --data-dir ./data --bind 0.0.0.0:7300 --log-level info --log-file log73.log
cargo run -p log73-backend -- --config-dir /tmp/log73-config --data-dir ./data
```

Start the frontend dev server in another terminal:

```bash
pnpm run dev
```

In development, Rsbuild proxies `/api`, `/ws`, and `/radiows` to the backend on port `7300`.

Open the app, then:

1. Open `/ui/open_log`.
2. Optionally use **Configure** to enable login.
3. Create or select a log.
4. Create or select a radio.
5. Open the logger.

## Production build

Build frontend assets:

```bash
pnpm run build
```

Build the backend:

```bash
cargo build --release -p log73-backend
```

The backend embeds and serves the built frontend assets from `dist/`.

Runtime path defaults:

- Linux config: `~/.config/log73/`
- Linux data: `~/.local/share/log73/`
- Linux contest rules: `~/.local/share/log73/contest-rules/`
- Linux launcher application root/app dir: `/opt/log73/` (`bin/log73-backend` under that root)
- Windows config: `%APPDATA%\log73\config\`
- Windows data: `%APPDATA%\log73\data\`
- Windows launcher application root/app dir: `%ProgramFiles%\log73\`
- macOS uses its platform-specific Log73 config/data/app directories.

Run the production backend from a source checkout:

```bash
./target/release/log73-backend --data-dir ./data
```

Production logging options are the same:

```bash
./target/release/log73-backend --data-dir ./data --bind 127.0.0.1:7300 --log-level debug
./target/release/log73-backend --data-dir ./data --bind 0.0.0.0:7300 --log-level info --log-file log73.log
```

Run `log73-launcher`:

```bash
cargo run -p launcher
```

## Client-side radios

Use a server-side radio when the radio hardware and CAT connection are on the
same computer as `log73-backend`. Use a client-side radio when the operator's
radio, serial ports, audio devices, or WSJT-X instance are on another computer.

Build and launch `log73-radio-client` from a source checkout:

```bash
make radio-client-build
./target/debug/log73-radio-client
```

The standalone Linux package installs it as
`/opt/log73/bin/log73-radio-client` and provides
a separate **log73-radio-client** desktop entry. The client binds its local
WebSocket only to `127.0.0.1` on an ephemeral port, then registers that URL
with the configured backend. `127.0.0.1` therefore means the computer running
the browser and `log73-radio-client`, not necessarily the backend computer.

The client configuration is stored in `log73-radio-client.json` in the
platform config directory. Its data directory contains `voicekeyer/` and the
client log. On Linux the defaults are:

```text
~/.config/log73/log73-radio-client.json
~/.local/share/log73/voicekeyer/
~/.local/share/log73/log73-radio-client.log
```

Configure the backend URL and optional HTTP Basic Auth credentials in the
client's **Configure** screen. The client keeps its local radio host running
while the backend is unavailable and retries registration. The main screen
reports registering, registered, backend unavailable, credentials rejected,
and lease replaced states. A stopped client makes its radio offline in the
Open Log screen; an offline client-side radio cannot be opened until the
client is started again.

Client-side radios are labelled **CLIENT-SIDE** in radio selection and logger
context. Configure them in `log73-radio-client`; the browser's Edit action is
read-only for these rows. Server-side radios remain configured in the browser.

Voice files are safe relative `.wav` files under `voicekeyer/`. They are
validated and loaded into memory at Start. Stop, change the files or voice
messages, and Start again to reload the deterministic cache. The first
release uses local output devices and does not provide HTTPS, TLS, or mixed-
content support for the local radio connection.

### Client-side WSJT-X

Enable WSJT-X on the radio configuration and use a logger opened in DATA mode.
The **WSJT-X** checkbox in that logger claims the radio's single WSJT-X target;
the UDP listener runs only while the checkbox is enabled, the radio reports
DATA mode, and that logger is targeted. Configure WSJT-X to send UDP to the
client computer's configured bind address and port. Logged ADIF is delivered
over the radio WebSocket to the targeted browser, converted into the normal
pending contact outbox, and submitted through the ordinary contacts API.

If the browser is on a different computer from `log73-radio-client`, the local
loopback connection will fail. The logger reports that `log73-radio-client` may
not be running on this computer or that the selected client radio belongs to
another operator.

## Release packages

Release packaging is configured with `cargo-dist` in `dist-workspace.toml`.
Tag pushes such as `v0.1.0` run `.github/workflows/release.yml`. Each release
publishes two independent applications on every platform:

- `log73-launcher`, which includes `log73-backend` and `data`
- `log73-radio-client`, which contains only the standalone radio client

- Windows `.msi` installers from cargo-dist
- macOS `.pkg` installers containing `log73-launcher.app` and
  `log73-radio-client.app` separately
- Linux `.deb` and `.rpm` packages with nFPM, using cargo-dist-built binaries
- cargo-dist archive artifacts for both applications and all configured targets

On modern macOS, Gatekeeper blocks the unsigned `.pkg` installers ("Apple
could not verify ... is free of malware"). To install anyway, open System
Settings → Privacy & Security and click "Open Anyway" after the block.

The launcher packages install `data` alongside their executable directory.
Application documentation is embedded in `log73-backend`. The radio client
packages have no launcher, backend, or shared-data dependency.

The release workflow builds frontend assets first so `log73-backend` embeds the current `dist/` output.

Local package planning:

```bash
cargo install cargo-dist --version 0.32.0 --locked
~/.cargo/bin/dist plan --allow-dirty
```

Linux native packages can be built with:

```bash
make deb
```

This uses `DEB_TARGET=x86_64-unknown-linux-gnu` and the `log73-launcher`
package version by default. Override them when needed:

```bash
make deb DEB_TARGET=aarch64-unknown-linux-gnu VERSION=0.1.0
```

`log73-launcher` main screen controls:

- Start/Stop backend process controls with status
- Open log file in the OS default editor/viewer
- Open app in the default browser
- Open app in browser app mode (`--app`) with `1200x800` initial size
- Updates screen to download latest `cty.csv` and `MASTER.SCP` into the data directory
- Menu button to open `log73-launcher` settings

`log73-launcher` settings screen controls:

- Backend binary path (editable)
- Config directory, data directory, and app directory
- Bind mode: `localhost only` (`127.0.0.1`) or `open` (`0.0.0.0`)
- Port (default `7300`)
- Log level and log file path
- App-mode browser choice: `chrome` / `chromium` / `edge`
- Set defaults button

`log73-launcher` settings are persisted in the Log73 platform config directory. Browser app mode uses a per-browser `--user-data-dir`; by default this is under the Log73 config directory (for example `~/.config/log73/chrome/` on Linux). On Linux, snap-managed browsers use a snap-compatible profile directory under `~/snap/<package>/common/` (for example `~/snap/chromium/common/log73-profile-chromium`). Stop uses graceful termination first (where supported) and falls back to force-stop after a timeout. `log73-launcher` diagnostics are written to `log73-launcher.log` in the platform data directory, beside the default `log73-backend.log`.

## Development checks

Frontend:

```bash
pnpm run lint
pnpm run build
```

Backend:

```bash
cargo fmt --all
cargo check --workspace
cargo run -p log73-backend -- --data-dir ./data --bind 127.0.0.1:7300 --log-level debug
cargo run -p log73-backend -- --data-dir ./data --bind 127.0.0.1:7300 --log-level info --log-file /tmp/log73.log
cargo run -p launcher
```

## Project layout

```text
src/                                  React/Rsbuild frontend
src/index.jsx                         frontend entry point
src/app/App.jsx                       frontend routes and theme application
src/screens/OpenLogScreen.jsx         log/radio selection screen
src/screens/CreateLogScreen.jsx       create log screen
src/screens/CreateRadioScreen.jsx     create radio screen, CAT transport, and Winkeyer settings
src/screens/LoggerScreen.jsx          logger state, websocket, contact commit flow
src/screens/loggerScreen/useRadioSocket.js radio websocket connection and state
src/logger/MainWindow.jsx             main logger entry/radio/CW-control UI
src/logger/LogWindow.jsx              QSO table
src/lib/api.js                        API and websocket URL helpers
src/domain/contactFields.js           contact field helpers
src/themes/themes.js                  theme metadata and persistence helpers
src/styles/*.css                      base styles and theme overrides

backend/                              Rust backend
backend/src/main.rs                   Axum routes, websocket handling, API handlers
radio-io/                             Radio I/O library crate
radio-io/src/radio_manager.rs         lazy/refcounted multi-radio manager and CW task
radio-io/src/websocket.rs             radio HTTP/websocket endpoint and command dispatch
radio-io/src/voice_keyer.rs           local voice-keyer audio loading, caching, and playback
radio-io/src/wsjtx.rs                 WSJT-X UDP listener and raw event forwarding
radio-io/src/flrig.rs                 FLRig-compatible XML-RPC listener lifecycle
launcher/                             Rust iced desktop launcher
launcher/src/main.rs                  launcher UI and backend process start/stop controls
radio-client/                         Rust/Iced client-side radio controller
radio-client/src/main.rs              local host, lifecycle, and registration UI
radio-client/src/backend_client.rs    backend registration, heartbeat, and lease handling
backend/src/auth.rs                   HTTP Basic Auth middleware
backend/src/db.rs                     SQLite schema and data mapping
backend/src/radio.rs                  CRUD/backend websocket messages
backend/src/static_assets.rs          embedded frontend asset serving
backend/src/contest_rules.rs          contest rule loading, inheritance, and summaries
backend/src/bands.rs                  amateur band helpers
backend/src/scoring.rs                incremental contest scoring helpers
```

## UI routes

```text
/                         redirects to /ui/open_log
/ui/open_log              select/create/delete logs and radios
/ui/config                configure login credentials
/ui/create_log            create a log
/ui/create_radio          create a radio
/ui/logger/:logId/:radioId logger for selected log and radio
```

Logger context includes:

```text
log_id
radio_id
log name
radio name
contest id
station callsign
operator callsign
```

Operator callsign is contest/QSO metadata, not an authentication identity.

## Backend API

All JSON API routes are under `/api`. The Cabrillo download endpoint also lives under `/api`.
See [HTTP API contract](docs/api-contract.md) for success/error shapes, endpoint
consumers, and the compatibility change from legacy `ok` envelopes to HTTP errors.

```text
GET    /api/contest-rules
GET    /api/contest-settings?contest_id=<contest_id>

GET    /api/logs
POST   /api/logs
GET    /api/logs/:id
PUT    /api/logs/:id
DELETE /api/logs/:id
GET    /api/logs/:id/qso-count
GET    /api/logs/:id/stats
POST   /api/logs/:id/adif
POST   /api/logs/:id/cabrillo
GET    /api/logs/:id/serial-allocation?field_adif=<field>
POST   /api/logs/:id/serial-allocation

GET    /api/logs/:log_id/contacts
POST   /api/logs/:log_id/contacts
DELETE /api/contacts/:id

GET    /api/radios
POST   /api/radios
GET    /api/radio-kinds
GET    /api/radios/:id
DELETE /api/radios/:id
GET    /api/radios/:id/cw-labels
GET    /api/radios/:id/message-labels
GET    /api/radios/cw-messages/default
POST   /api/radios/cw-messages/validate
GET    /api/radios/digital-messages/default
POST   /api/radios/digital-messages/validate
GET    /api/radios/voice-messages/default
POST   /api/radios/voice-messages/validate
```

Radio responses include `radio_ws_url`. It is currently a relative URI such as
`/radiows?radio_id=3`; clients also accept absolute HTTP(S) or WS(S) URLs so the
radio I/O service can move to another process or host later.

Radio mutation rules:

- Deleting a log also deletes its QSOs.
- Radios currently used by either websocket cannot be updated or deleted.
- The CRUD backend initializes radio I/O from the persisted radio list and synchronizes successful
  creates, updates, and deletes into radio I/O's in-memory configuration.

## Websocket API

CRUD/backend websocket:

```text
/ws?session_id=<uuid>&logger_id=<uuid>&log_id=<log_id>&radio_id=<radio_id>
```

The frontend stores `session_id` in browser local storage and includes it on locally logged contacts as `contact.meta.sessionId`. The backend uses it to avoid echoing the same committed contact back to the originating websocket.

Radio I/O websocket (the URI comes from `radio_ws_url`):

```text
/radiows?radio_id=<radio_id>
```

Server radio state messages:

```json
{ "type": "radio_status", "online": true }
{ "type": "radio_state", "frequency_hz": 14025000, "mode": "CW", "rit_offset_hz": 0 }
```

`radio_status` reports whether CAT/rig control is currently online. It is sent when the websocket starts and whenever the CAT status changes.

Server log/contact messages:

```json
{ "type": "log_entry", "contact": { "meta": { "status": "Committed" }, "adif": {} } }
{ "type": "contact_deleted", "id": 123, "log_id": 1 }
```

Server keying completion message:

```json
{ "type": "message_sent", "request_id": "uuid-or-client-id" }
```

Client radio commands:

```json
{ "type": "set_frequency", "frequency_hz": 14025000 }
{ "type": "set_mode", "mode": "SSB" }
```

Client keying commands:

```json
{ "type": "send_text", "request_id": "uuid-or-client-id", "text": "CQ TEST K1ABC", "wait_for_completion": true }
{ "type": "send_text", "request_id": "uuid-or-client-id", "text": "operator1/CQ.wav", "wait_for_completion": true }
{ "type": "stop_keying" }
{ "type": "set_wpm", "wpm": 25 }
```

The browser renders configured CW/digital message templates and voice file-name templates from the current logger fields before sending them. Digital message definitions may use `{NEWLINE}` for a literal line break. Sent serial fields are padded to at least two digits in CW/CW-R and three digits in DATA/RTTY. In phone modes, `send_text.text` is a WAV path relative to `voicekeyer/`.

## Database

SQLite database file:

```text
<data-dir>/log73.db
```

On Linux, the default data directory is `~/.local/share/log73/`, so the default database path is `~/.local/share/log73/log73.db`. The database is created automatically.

File-backed databases use SQLite WAL mode. Linux and macOS use
`synchronous=FULL`; Windows uses `synchronous=NORMAL` to reduce commit latency.
On Windows, recent acknowledged writes can be lost after a power failure or OS
crash, although transactions remain consistent. This setting does not require a
schema migration. SQLite's default automatic checkpoint policy is retained.

The backend uses a shared, write-through database cache. Configuration, logs,
radio records, contact ownership, counts, and reservation counters load at
startup; full contacts load once per log on demand. Warm reads, exports, and
validation lookups bypass SQLite and its worker queue. Serial maxima are indexed
in memory, but every contact write and serial reservation still commits to
SQLite before success is returned. Failed writes leave cached data unchanged.
Loaded logs remain cached until deletion or shutdown; memory use grows with the
logs accessed during that run. The backend must own all live database writes:
direct SQLite edits or a second backend writing the same file require stopping
the backend and restarting it afterward. External-writer detection is not provided.
Authentication checks refresh settings from this cache before validating a
request; bandmap/callsign reads also refresh stale derived log state. Successful
commits remain visible even if their original request was cancelled.
Immutable contest definitions are shared across application-state clones, so
request dispatch does not copy the entire catalog.

Keep the live database on local storage that supports SQLite WAL; network shares
are not supported. Use SQLite's backup API for live backups, or stop the backend
cleanly before copying `log73.db`. Copying only `log73.db` while it is running can
omit committed data still present in `log73.db-wal`; do not delete WAL sidecar
files from a running database.

Request completion logs include a request ID, method, path, status, total latency,
authentication time, handler time, database queue/execution time, and blocking
queue/execution time. Handler time includes the database and blocking stages,
so these fields are not additive. Query strings, authentication headers, and
cookies are excluded. Detailed stage events appear at debug level; operations
and requests exceeding 200 ms emit warnings. Console and file output use
background writers, flushed on normal shutdown; a full logging queue can drop
records rather than delaying request workers.
Summaries also include `db_cache_hits`, `db_cache_misses`, `db_cache_loads`,
`db_read_commands`, and `db_write_commands`. These count cache accesses and
worker commands, not individual SQL statements. A cold contact load may occur
inside a write command; `db_cache_loads` reports that load separately.

For an isolated optimized-binary latency benchmark, see
[scripts/README.md](scripts/README.md#backend-latency-benchmark).

Tables:

```text
config
logs
radios
qsos
```

Important schema notes:

- `logs` stores log name, contest id, station callsign, and contest parameter JSON.
- `radios` stores radio driver, CAT transport settings, keyer settings, sound device ids, and CW/voice message text.
- `qsos.LOG_ID` references `logs.ID`.
- `log_serial_state` stores durable one-at-a-time reservations for multi-transmitter global serial fields.
- `idx_qsos_log_id` indexes `qsos(LOG_ID)`.
- Foreign keys are enabled.
- Tables are SQLite `STRICT` tables.

There are no migrations yet. If schema changes during development, remove `log73.db` from the active data directory manually and restart the backend.

## Radio configuration

Each radio row contains:

```text
name
radio_kind
transport_kind
tcp_host
tcp_port
serial_port
serial_baud_rate
options
cw_tuning_increment_hz
ssb_tuning_increment_hz
rit_clear_on_log
voice_input_device_id
voice_output_device_id
cw_keyer_type
winkeyer_serial_port
cw_serial_port
cw_serial_baud_rate
cw_serial_line
cw_messages
digital_messages
voice_messages
```

Create-radio defaults:

```text
radio_kind: dummy
transport_kind: none
tcp_host: 127.0.0.1
tcp_port: 5002
serial_port: ""
serial_baud_rate: 115200
options: ""
cw_tuning_increment_hz: 20
ssb_tuning_increment_hz: 100
rit_clear_on_log: false
voice_input_device_id: null
voice_output_device_id: null
cw_keyer_type: none
winkeyer_serial_port: ""
cw_serial_port: ""
cw_serial_baud_rate: 9600
cw_serial_line: dtr
cw_messages: built-in default Run/S&P CW function-key messages
digital_messages: built-in Run/S&P digital function-key messages (initially copied from the CW defaults)
voice_messages: built-in default Run/S&P voice function-key messages
```

Voice messages use the same Run/S&P F-key text format as CW messages. The value after the comma is a WAV path relative to `<data-dir>/voicekeyer/` (for example `operator1/CQ.wav`), or an action token such as `{Action:Clear}`. Voice file paths may include message-field placeholders such as `{OPERATOR}` and `{STATION_CALLSIGN}`; those are resolved when the message is sent. Empty voice-message file values unregister that radio/mode F-key.

Radio connections are lazy. Opening a logger with `radio_id=X` starts or reuses that radio's managed connection. Closing the logger releases it. When the reference count reaches zero, the backend disconnects and removes the managed radio.

Each radio has one async command queue, so CAT commands for that radio are serialized.
If CAT is offline, reconnect attempts back off exponentially from `1s` to a `10s` maximum.

## Radio behavior

Radio state is represented as:

```text
frequency_hz
mode
rit_offset_hz
```

`USB` and `LSB` from `radio-cat-rs` are normalized to frontend mode `SSB`.

When the frontend asks for `SSB`, the backend chooses:

- `LSB` on 160m, 80m, and 40m
- `USB` on 20m and shorter bands

Band selection from the logger sends both:

1. set frequency to the selected band's lower edge
2. set mode to the currently selected logger mode

This is intentional because many radios restore a per-band last-used mode when changing bands.

## Contact data

Contacts now have two maps:

```text
meta  transient/state/identity fields
adif  logged QSO fields
```

Important `adif` fields:

```text
QSO_DATE_TIME_ON  seconds since UTC epoch
STATION_CALLSIGN  selected log's station callsign
OPERATOR          prompted operator callsign
CONTEST_ID        contest id
CALL              worked station
BAND              band name
FREQ              frequency in Hz
MODE              normalized mode
CONT              worked station continent from the callsign lookup
PFX               callsign/WPX prefix derived from CALL
APP_LOG73_DXCC_PFX worked station DXCC/WAE primary prefix
MY_DXCC           station callsign ADIF DXCC number
MY_CONT           station callsign continent
APP_LOG73_MY_DXCC_PFX station callsign DXCC/WAE primary prefix
```

Important `meta` fields:

```text
logId      database log id
id         database QSO id
status     Pending, Updating, Failed, or Committed
sessionId  frontend websocket session id
clientId   temporary frontend id for pending rows
force      validation override flag
pts        scored QSO points
mult       scored multipliers credited by this QSO
bonus      scored bonus points credited by this QSO
dupe       whether the QSO is currently a dupe
```

Fields mapped to database columns are stored directly from `contact.adif` into `qsos`. Extra ADIF fields are serialized into the `JSON` column. `contact.meta` is transient and is not stored in the QSO JSON payload.

Committed contacts are loaded from the backend. Pending/updating contacts are cached in browser local storage as an offline/outbox cache.

## Contest rules

Contest rules use the versioned v2 authoring schema and are loaded from YAML files in `<data-dir>/contest-rules/`. In a source checkout, run the backend with `--data-dir ./data` to use the bundled rules. The catalog currently resolves 39 contest variants.

V2 supports reusable value sets, field presets, overlay-only profiles, contest inheritance, and keyed list merging. Long flat value lists can live in `.dat` files. The loader expands those authoring features into one resolved object containing structured setup/exchange fields, scoring, Cabrillo configuration, referenced values, and a typed QSO table. The table is derived by default and can be replaced explicitly.

`GET /api/contest-rules` returns contest summaries with their setup fields. `GET /api/contest-settings?contest_id=<id>` returns the complete resolved v2 object; it does not expose authoring-only preset, profile, inheritance, or value-set references.

See [Contest rule schema](docs/contest-rules.md) for the authoring format and merge behavior. ADIF export uses committed QSO data and derives `QSO_DATE` and `TIME_ON` from the stored `QSO_DATE_TIME_ON` epoch.

## UI themes

The config screen includes the theme and zoom selectors. The selected theme is stored in browser local storage under `log73.theme` and applied by adding a theme class to `document.body`.

Available themes:

```text
Default
Modern Dark Radio
Classic Terminal
Clean Light Desktop
High Contrast
```

## Logger UI behavior

- Station callsign comes from the selected log.
- Operator callsign is prompted when opening the logger and can be changed with Ctrl+O.
- Callsigns are uppercased and limited to 12 characters.
- If the callsign field contains a number and Enter is pressed, it is treated as a frequency in kHz and sent to the radio.
- Radio mode/frequency come from backend websocket radio state.
- The server indicator shows websocket connection status.
- The title bar shows log, radio, contest, mode, and frequency.
- CW WPM is stored in browser local storage under `log73.cw_wpm` and sent to the backend when the websocket is connected.
- Function-key labels are loaded from `/api/radios/:id/message-labels` for separate CW/digital/voice and Run/S&P banks.
- Run/S&P operating mode chooses which function-key bank is active; radio mode chooses CW, digital, or voice messages. DATA/RTTY messages transmit through FLDigi when this logger owns the Digital I/O target.
- Run F1 can be repeated automatically after CW, voice-keyer, or FLDigi transmit completion when repeat is enabled.
- Ctrl+K opens Send Text for CW or targeted FLDigi DATA/RTTY operation.
- S&P F1 sends the QRL message and then switches to Run mode.
- Stop Sending sends a websocket `stop_keying` command to stop CW, voice, or active FLDigi DATA/RTTY transmission.
- Exit Logger returns to the log/radio selection screen.
- Fixed exchange fields are read-only and skipped during tab navigation.
- RST validation depends on mode:
  - CW: three digits, `111` through `599`
  - non-CW: two digits, `11` through `59`
- The QSO table is sorted newest first.
- Pending/uncommitted contacts are highlighted until committed by the backend.

## Limitations / future work

- Contest scoring and validation are still incomplete; YAML metadata is loaded for future validation work.
- Basic Auth is intentionally simple local auth with a single configured user; there are no sessions, roles, or per-user permissions.
- No database migrations yet.
- Backend does not start or supervise external CAT daemons.
- Radio support is limited by the `radio-cat-rs` factory model list (see `/api/radio-kinds`).
- DX cluster and band map support exist, but reconnect/backoff tuning and broader contest-rule enforcement (for example SO2R and multi-transmitter constraints) still need more work.
