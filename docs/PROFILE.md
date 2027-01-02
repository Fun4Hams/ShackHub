# The profile file

Everything you set up in the web UI ends up in one YAML file, the profile. You
can edit it in the **Profile** tab, which checks it before it saves, or with any
text editor; ShackHub picks up the change. This page lists every setting.

A profile from the ground up:

```yaml
version: 1
name: My shack
endpoints:                                   # radios and services
  sdr: { kind: tci, url: "ws://127.0.0.1:50001" }
surfaces:                                    # controllers and web panels
  x1: { kind: midi, port: "X-Touch One", profile: xtouch-one }
mappings:                                    # a control does something
  - name: PTT
    input: { surface: x1, cc: 64 }
    control: { kind: button }
    action: { set: { key: radio.sdr.tx.ptt, value: "{pressed}" } }
feedback:                                    # a controller shows something
  - key: radio.sdr.tx.ptt
    output: { surface: x1, led: { cc: 64 } }
```

| Section | For | Described in |
|---|---|---|
| `version`, `name` | version of the file format (1), a name of your choice | |
| `endpoints` | radios, rotators, switches, loggers, MQTT, HTTP | [below](#endpoints-radios-and-services) |
| `surfaces` | controllers and web panels | [below](#surfaces-controllers-and-panels) |
| `mappings` | what a button, knob or fader does | [below](#mappings) |
| `feedback` | lights, displays and motor faders | [below](#feedback) |
| `automations`, `sync` | what happens by itself | [below](#automations-and-sync) |
| `selectors` | one set of controls for several radios | [below](#selectors) |
| `safety`, `antenna_ports` | limits for transmitting | [below](#safety) |
| `station`, `operators`, `memories`, `directions`, `psk_reporter`, `qrz`, `iaru_region`, `server`, `users` | your station and the web UI | [below](#station-memories-and-web-ui) |

**Keys** name every value ShackHub knows, such as `radio.sdr.rx1.mode`. The
**State** tab shows those that have a value right now, [COMMANDS.md](COMMANDS.md)
lists them all. For ready answers to common wishes see [HOW-TO.md](HOW-TO.md). A key `var.<name>` is yours: set it with a button and use it in
conditions.

**Conditions** (`when`, `on_when`, `blink_when`) are a key (`var.shift`), its
opposite (`!var.shift`), a comparison (`radio.sdr.rx1.mode == CWU`, also `!=`
`>` `<` `>=` `<=`), or a [formula](../README.md#formulas) that starts with `=`.

**Texts** may contain `{key}` or `{key:format}`. The formats are `freq`
(14.074.000), `int`, `0` to `3` (decimals), `db` and `bool` (`true`/`false`).

Any entry in `endpoints` and `surfaces` can be switched off with
`enabled: false`. It keeps its settings and mappings.

## Endpoints: radios and services

The name of an entry is part of its keys: `sdr` gives `radio.sdr.…`.

```yaml
endpoints:
  thetis:  { kind: tci, url: "ws://127.0.0.1:50001" }
  rig:     { kind: rigctld, address: "127.0.0.1:4532", poll_ms: 500 }
  yaesu:
    kind: kenwood
    dialect: yaesu                           # ts2000 (default), yaesu, or zz for Thetis over CAT
    serial: { port: "/dev/tty.usbserial-1410", baud: 38400 }   # or address: "192.168.1.30:4533"
    audio: "USB Audio CODEC"                 # sound device with the received sound
    audio_out: "USB Audio CODEC"             # sound device for transmitting
  icom:
    kind: icom
    serial: { port: COM5, baud: 115200 }     # or address: of a CI-V bridge
    civ_address: "94"                        # of the radio, in hex
    controller: "E0"                         # ShackHub's own address (default)
    max_power_w: 100                         # to show the power in watts
  stick:
    kind: rtl_tcp                            # an RTL-SDR stick as a receiver
    address: "192.168.1.50:1234"
    follow: yaesu                            # goes along with this radio (default: on its own)
    sample_rate: 2400000                     # default; or 1920000, 1200000, 960000, 240000
    gain_db: 30                              # default: automatic
    ppm: 0.5                                 # how far its clock is off
    hf: direct                               # below 25 MHz: direct sampling (default), or tuner
    converter_hz: 125000000                  # only with a converter in front of it
    antennas: { 20m: 3, 40m: 2, other: 1 }   # antenna for each band, if it is on a port of an antenna switch
    antenna_off_on_tx: true                  # default: off its antenna while any radio transmits; PTT waits for that
  hackrf:
    kind: hackrf                             # a HackRF One as a receiver, for many bands at once
    address: "192.168.1.51:1234"             # only if it is on another computer, where "shackhub hackrf" runs
    follow: yaesu                            # and ppm, converter_hz, antennas, antenna_off_on_tx as for rtl_tcp
    sample_rate: 19200000                    # default; or 14400000, 9600000, 4800000, 2400000
    gain_db: 24                              # default; 0 to 102
  rotor:   { kind: rotctld, address: "127.0.0.1:4533", min_az: 0, max_az: 450, min_el: 0, max_el: 90 }
  genius:  { kind: antenna_genius, address: "192.168.1.40:9007" }
  proxy:
    kind: rigctld_server                     # WSJT-X, Log4OM and others use the radio through ShackHub
    listen: "127.0.0.1:4532"
    radio: thetis
    allow_ptt: true                          # programs may transmit (default: no)
    allow: ["192.168.1.0/24"]                # who may connect (default: everyone who reaches it)
  n1mm:
    kind: logger
    listen: ["0.0.0.0:12060", "0.0.0.0:12040"]   # or off
    my_locator: JN58td
    send_to: "127.0.0.1:2333"                # QSOs from the panel go there
    send_as: adif                            # n1mm (default) or adif
  cluster:
    kind: dx_cluster
    address: "dx.example.org:7300"
    call: DL1ABC-2
    password: "secret"                       # only if the cluster asks for one
    commands: ["sh/dx 50"]                   # sent after the login
    max_age_min: 30
    send_spots: true                         # allow spots from a panel (default: no)
```

`poll_ms` is how often a radio is asked for its values (default 500). It works for
`rigctld`, `kenwood`, `icom`, `rotctld`, `antenna_genius` and `antenna_switch`.
`rigctld`, `kenwood` and `icom` take `audio` and `audio_out`. `tci`, `rigctld`
and `kenwood` take your own `commands`, with `key`, `command`, `set`, `update`
and `query`: see [COMMANDS.md](COMMANDS.md).

### MQTT

```yaml
endpoints:
  shack:
    kind: mqtt
    url: "mqtt://192.168.1.10:1883"
    username: shackhub
    password: "secret"
    client_id: shackhub-1                    # default: made up at each start
    subscribe: ["shack/antenna/state", "shack/rotor/#"]
    bridge:                                  # the other way: ShackHub's values go to MQTT
      topic: shackhub                        # radio.sdr.rx1.mode → shackhub/radio/sdr/rx1/mode
      publish: ["radio.*"]                   # which keys (default)
      commands: ["radio.sdr.rx1.vfo.a.freq"] # which may be set over MQTT (default: none)
      retain: true                           # default
      interval_ms: 200                       # at most one message per key in this time
```

`shack/antenna/state` becomes the key `mqtt.shack.shack.antenna.state`. How to
use it is in [COMMANDS.md](COMMANDS.md#mqtt-broker-kind-mqtt). To set the
frequency from MQTT, send to `shackhub/set/radio/sdr/rx1/vfo/a/freq`.

### HTTP

```yaml
endpoints:
  amp:
    kind: http
    base_url: "http://192.168.1.20"
    username: admin                          # only for a device behind a login
    password: "secret"
    headers: { Authorization: "Bearer abc123" }
    poll:                                    # values to read
      - { name: temperature, path: /api/status, json: /temp, interval_ms: 2000 }
```

This gives the key `http.amp.temperature`. `json` says where the value is in a
JSON answer; without it the whole answer is the value.

### Antenna switch

```yaml
endpoints:
  antennas:
    kind: antenna_switch
    url: "mqtt://192.168.1.10:1883"          # or http://… of the switch
    username: shackhub
    password: "secret"
    antennas: [Beam, Dipole, Vertical, Loop]
    ports: [sdr, ftx1]                       # the radio on each port, "" for none
    port_names: [SDR, FTX-1]                 # the switch's own names, optional
    set: "shack/antenna/{port}/set"
    payload: "{antenna}"
    state: "shack/antenna/{port}/state"      # where the switch reports
    json: "/ports/{port}"                    # where in a JSON report
    poll_ms: 1000                            # HTTP: how often to read it
    shared: false                            # true: several radios may use one antenna
```

### Wavelog

```yaml
endpoints:
  wavelog:
    kind: wavelog
    url: "https://log.example.org"
    accounts:
      club: { token: wl2_abc }
    radios:
      sdr: { accounts: [club], name: Hermes, power: "= {radio.sdr.tx.power}" }
    qsy_listen: "127.0.0.1:54321"            # where Wavelog asks to tune, or off
    cat_url: "https://shack.example.org/qsy" # only if the browser needs another address
    qsy_secret: long-random-text             # needed when qsy_listen is open to the network
    insecure: false                          # true: accept a self-signed certificate
```

More in the [README](../README.md#wavelog).

### Cameras

```yaml
endpoints:
  nvr:
    kind: camera
    make: reolink                            # a Reolink camera or recorder (NVR)
    url: "http://192.168.1.60"               # its address only
    channel: 0                               # NVR: the camera for controls without a channel
    username: shack
    password: "secret"
  yard:
    kind: camera
    make: onvif                              # most other makes, also recorders
    url: "http://192.168.1.62:8000"          # with the ONVIF port; channel as above
    username: shack
    password: "secret"
  roof:
    kind: camera                             # by its address
    url: "http://192.168.1.61/snapshot.jpg"  # a JPEG picture, an MJPEG stream or rtsp://…
    username: shack
    password: "secret"
    insecure: false                          # true: accept a self-signed certificate
    ptz:                                     # only if it can turn: addresses from its manual
      left: "http://192.168.1.61/ptz?move=left"
      right: "http://192.168.1.61/ptz?move=right"
      stop: "http://192.168.1.61/ptz?move=stop"
    presets:
      Beam: "http://192.168.1.61/ptz?preset=1"
```

These are only for a camera by its address: `ptz` knows `left`, `right`, `up`, `down`, `zoom_in`, `zoom_out` and `stop`. Reolink
and ONVIF need neither `ptz` nor `presets`: ShackHub asks the camera. A `camera` control on a
panel shows it: `{ type: camera, camera: roof }`, or one camera of a recorder, counted
from 0: `{ type: camera, camera: nvr, channel: 3 }`.

More in the [README](../README.md#webcams).

### Weather and propagation

```yaml
endpoints:
  weather:
    kind: weather                            # warnings of the DWD and wind, for `station.grid`
    grid: JO34wd                             # optional: another place, six characters
  sun:
    kind: propagation                        # solar data and band conditions, nothing to set
```

Both know `server`, for tests or a Bright Sky server of your own. The controls `weather` and `propagation` show the first
device of their kind. More in the [README](../README.md#weather-warnings).

## Surfaces: controllers and panels

```yaml
surfaces:
  x1:   { kind: midi, port: "X-Touch One", profile: xtouch-one }
  pads: { kind: midi, port: "Launchpad", output_port: "Launchpad MIDI 2" }
  desk: { kind: xctl, address: "192.168.1.50", port: 10111, profile: xtouch-universal }
  deck: { kind: streamdeck, serial: AL12H1A00001, brightness: 70 }
```

| Setting | Meaning |
|---|---|
| `port` (`midi`) | part of the MIDI port's name |
| `output_port` | the port for lights and displays, if its name differs |
| `profile` | `xtouch-one`, `xtouch-universal` or `mackie`: how its displays and meters work. Others need none |
| `address`, `port` (`xctl`) | X-Touch over the network: its IP address, and the UDP port here (default 10111) |
| `serial`, `brightness` | Stream Deck: which one if there are several, and its brightness in percent (default 70) |

### Web panels

The panel editor writes these; there is rarely a reason to do it by hand.

```yaml
surfaces:
  shackpanel:
    kind: web
    title: Shack
    grid: { columns: 12 }
    controls:
      freq:  { type: frequency, at: [0, 0], size: [6, 2], key_up: arrowup, key_down: arrowdown }
      ptt:   { type: button, at: [6, 0], size: [2, 2], label: PTT, color: "#d92d2d", hotkey: space }
      mode:  { type: selector, at: [8, 0], size: [4, 1], choices: [LSB, USB, CWU], names: [LSB, USB, CW] }
      power: { type: meter, at: [8, 1], size: [4, 1], unit: W, range: [0, 100], warn: 90 }
      scope: { type: spectrum, at: [0, 2], size: [12, 5], mirror: false, hide_spots: true }
      sound: { type: audio, at: [0, 7], size: [3, 1], codec: opus }
      keyer:
        type: cw_keyer
        at: [3, 7]
        size: [6, 4]
        messages:
          - { name: CQ, text: "CQ CQ DE {mycall} {mycall} K" }
      ants:
        type: antenna_switch
        at: [0, 11]
        size: [6, 3]
        choices: ["1", "2"]                  # the antennas
        names: [Beam, Dipole]
        off: "0"                             # the value for no antenna
        shared: false
        rows:
          - { name: HF, key: var.antenna_1, shows: mqtt.shack.shack.antenna.state, radio: sdr }
    layouts:                                 # other arrangements for small screens
      phone:
        columns: 4
        controls:
          ptt: { at: [0, 0], size: [4, 2] }
```

- `at` is column and row from 0, `size` width and height in grid cells.
- `type` is one of `button`, `switch`, `knob`, `fader`, `selector`, `frequency`,
  `display`, `led`, `meter`, `analog_meter`, `band_map`, `memories`, `rotator`,
  `antenna_switch`, `spectrum`, `audio`, `microphone`, `recorder`, `log_qso`, `send_spot`,
  `ft8`, `cw_skimmer`, `cw_keyer`, `rtty_skimmer`, `rtty_keyer`,
  `world_map`, `camera`, `weather` and `propagation`.
- `range` is the value at both ends of a knob, fader or meter, `warn` where a
  meter turns red. A meter with `unit: dBm` shows S units.
- `hotkey`, `key_up` and `key_down` are keys on the keyboard, such as `space`,
  `f1` or `arrowup`.
- `mirror` is for a radio that sends its spectrum the wrong way round,
  `hide_spots` leaves out the cluster spots. `codec` is `opus` or `full`
  (uncompressed).
- `layouts` are for `phone` and `tablet`. Controls not listed don't appear there.

## Mappings

A mapping has an `input`, says what kind of `control` it is, and what `action`
follows. `name` is for you, `when` limits it to a condition.

**`input`** is the `surface` (or a list) and one of `note`, `cc`, `pitch_bend: true`,
`program`, or for a web panel `control`. `channel` (1 to 16) is only needed if the
same number arrives on several channels. **Mappings → Learn** finds them for you.

**`control`**:

| `kind` | Settings |
|---|---|
| `button` | `on`: `press` (default), `release`, `short`, `long` or `double`; `long_ms`: how long is long (500). `mode`: `momentary` (default), or `latching`, which with `value: "{pressed}"` switches with each press |
| `absolute` (faders, knobs with ends) | `range: [0, 100]` (default 0 to 1), `invert: true`, `takeover: pickup` (does nothing until the knob passes the present value; default `jump`), `curve` |
| `relative` (encoders, jog wheels) | `encoding`: `twos_complement`, `sign_magnitude`, `binary_offset`, `inc_dec: { up: 65, down: 1 }` or `absolute_delta: { wrap: true }` |
| `choice` (selectors and band maps on a panel) | none; `{value}` is the choice |

A `curve` is `linear`, `log: { range_db: 50 }` for volume, `exp: { exponent: 2 }`,
or a `table` of points: `table: [[0, 0], [0.5, 0.2], [1, 1]]`.

**`action`**, one of:

```yaml
mappings:
  - name: Sideband
    input: { surface: x1, cc: 1 }
    control: { kind: button }
    action: { set: { key: radio.sdr.rx1.mode, value: USB } }
  - name: Mute
    input: { surface: x1, cc: 2 }
    control: { kind: button }
    action: { toggle: radio.sdr.mute }
  - name: Next mode
    input: { surface: x1, cc: 3 }
    control: { kind: button }
    action: { cycle: { key: radio.sdr.rx1.mode, values: [LSB, USB, CWU] } }
  - name: Next radio
    input: { surface: x1, cc: 4 }
    control: { kind: button }
    action: { select: { name: radio, to: next } }          # or prev, or the name of a choice
  - name: Layer 2
    input: { surface: x1, cc: 5 }
    control: { kind: button }
    action: { layer: { set: two } }                        # for conditions: var.layer == two
  - name: A command of the radio
    input: { surface: x1, cc: 6 }
    control: { kind: button }
    action: { raw: { endpoint: sdr, command: "tune:0,true;" } }
  - name: Antenna 2
    input: { surface: x1, cc: 7 }
    control: { kind: button }
    action: { mqtt_publish: { endpoint: shack, topic: shack/antenna/set, payload: "2", retain: false } }
  - name: Amplifier on standby, held for one second
    input: { surface: x1, cc: 8 }
    control: { kind: button, on: long, long_ms: 1000 }
    action: { http_request: { endpoint: home, method: POST, path: /api/standby, body: '{"on": true}' } }
  - name: Two things at once, only with Shift
    when: var.shift
    input: { surface: x1, cc: 9 }
    control: { kind: button }
    action:
      macro:
        - set: { key: radio.sdr.rx1.mode, value: CWU }
        - set: { key: radio.sdr.rx1.vfo.a.freq, value: "14030000" }
  - name: Volume
    input: { surface: x1, cc: 70 }
    control: { kind: absolute, curve: { log: { range_db: 50 } }, takeover: pickup, invert: false }
    action: { set: { key: radio.sdr.volume } }
  - name: Tuning
    input: { surface: x1, cc: 88 }
    control: { kind: relative, encoding: { inc_dec: { up: 65, down: 1 } } }
    action:
      step:
        key: radio.sdr.rx1.vfo.a.freq
        mode_key: radio.sdr.rx1.mode                       # the steps below depend on it
        base:
          default: { min: 10, max: 5000 }
          CW: { min: 1, max: 500 }
          FM: { min: 12500, max: 100000, snap: 12500 }
        snap: true                                         # round to whole steps
        acceleration: { slow: 4, fast: 16, curve: 1.5, smoothing_ms: 120, hold_ms: 200 }
        min: 0                                             # limits of the value
        max: 60000000
```

- `set` without `value` takes the position of the control. `"{pressed}"` is on
  while a button is held.
- `step`: `base` is one step size or one per mode. Turning faster than `slow`
  clicks per second enlarges the step, up to `max` at `fast`; `smoothing_ms`,
  `hold_ms` and the acceleration's `curve` shape it. `min_from` takes the
  smallest step from a key, e.g. the tune step set in Thetis.
- `script` is reserved and does nothing yet.

## Feedback

A rule shows a `key`, or a `text`, on an `output`. `when` limits it to a condition,
so two rules can share one display.

```yaml
feedback:
  - key: radio.sdr.tx.ptt
    output: { surface: x1, led: { cc: 64 } }
  - key: mqtt.shack.shack.antenna.state
    output: { surface: x1, led: { cc: 20, on_when: "mqtt.shack.shack.antenna.state == 1", blink_when: radio.sdr.tx.ptt } }
  - key: radio.sdr.rx1.meter.s
    output: { surface: x1, bar: { cc: 90, min: -121, max: -13, out_range: [0, 127] } }
  - key: radio.sdr.volume
    output: { surface: x1, fader: { cc: 70, touch_note: 110, curve: { log: { range_db: 50 } }, range: [0, 1] } }
  - text: "{radio.sdr.rx1.mode}|{radio.sdr.rx1.vfo.a.freq:freq}"
    when: "!var.shift"
    output: { surface: x1, display: lcd, color: green }
  - key: radio.sdr.rx1.meter.s
    output: { surface: desk, meter: { strip: 1, min: -121, max: -13 } }
```

| Output | Settings |
|---|---|
| `led` | `note` or `cc`; `on_when` and `blink_when` instead of the key's own value; for pads with colours `on_value`, `off_value`, `blink_value` and `blink_channel` (see [CONTROLLERS.md](CONTROLLERS.md)) |
| `bar` | LED ring or bar: `cc`, the value at both ends (`min`, `max`), and what is sent there (`out_range`) |
| `fader` | motor fader: `cc`, or none for pitch bend; `range` and `curve` as in the mapping; `touch_note`: the motor rests while you hold it |
| `meter` | level meter of a Mackie controller: `strip` 1 to 8, `min`, `max` |
| `display` | X-Touch One: `lcd`, `segments`. X-Touch and Mackie: `scribble1` to `scribble8`, `timecode`, `assignment`. Stream Deck: `key0`, `dial0` and so on. A `\|` in the text starts the second line. `color`: black, red, green, yellow, blue, magenta, cyan or white |
| `control` | a control on a web panel |

`channel` sets the MIDI channel of the output.

## Automations and sync

```yaml
automations:
  - name: Beam on 20 m
    on: radio.sdr.rx1.band                   # when this changes
    is: [20m, 15m]                           # to one of these (without it: to anything)
    when: var.automatic
    do:
      - mqtt_publish: { endpoint: shack, topic: shack/antenna/set, payload: "1" }
sync:
  - { from: radio.sdr.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq }      # one way
  - keys: [radio.sdr.rx1.mode, radio.ftx1.rx1.mode]                        # both ways
    when: var.sync
    map: { SAM: AM }                                                       # other names for a value
  - from: radio.sdr.rx1.vfo.b.freq
    to: radio.ftx1.rx1.vfo.b.freq
    formula: "= value - 116000000"
```

Automations take the same actions as a button, except `step` and anything that
transmits. More in the README: [syncing radios](../README.md#syncing-radios),
[automations](../README.md#band-switching-and-automations).

## Selectors

```yaml
selectors:
  radio: [sdr, ftx1]
mappings:
  - name: PTT of the chosen radio
    input: { surface: x1, cc: 64 }
    control: { kind: button }
    action: { set: { key: "radio.$radio.tx.ptt", value: "{pressed}" } }
```

`$radio` stands for the present choice, the first one after the start. The
action `select` changes it.

## Safety

```yaml
safety:
  ptt_timeout_s: 180                         # release PTT and TUNE after this time (default: never)
  max_drive: 50                              # no more drive than this, whoever asks (0 to 100)
  interlock: true                            # only one radio transmits at a time
  antenna_settle_ms: 500                     # no PTT this long after switching the antenna (default)
antenna_ports:
  4x4 port 1: { radio: sdr, key: var.antenna_1, shows: mqtt.shack.shack.antenna.state }
```

These hold for controllers, panels, programs and MQTT alike. `ptt_timeout_s` ends
only what ShackHub keyed, not a transmission started at the radio.
`antenna_ports` says which key switches the antenna of which radio, so that it is
not switched while that radio transmits. An `antenna_switch` endpoint does that
by itself.

## Station, memories and web UI

```yaml
station: { call: DL1ABC, grid: JN58 }        # for FT8, CW and RTTY
operators: [{ call: DL2XYZ, grid: JN58 }]    # others who take turns with it
psk_reporter: { enabled: true, antenna: "Dipole, 10 m up" }   # public website
qrz: { username: DL1ABC, password: "secret" }                 # callsign lookup
iaru_region: 1                               # band plan: 1 (default), 2 or 3
place_search: https://nominatim.example.org/search   # rotator: own Nominatim server instead of OpenStreetMap's
memories:
  FT8 20 m: { freq: 14074000, mode: DIGU, filter: 3000 }
directions: { Japan: 40, USA East: 297 }     # favorites of the rotator compass, in degrees
server: { listen: "127.0.0.1:8737" }         # 0.0.0.0:8737 for other computers too
```

`users` holds the accounts of the web UI, each with `password` (a hash, not the
password itself), `role` (`listener`, `viewer`, `operator` or `admin`) and `tx`, the right to
transmit. A `listener` also has `panel`, the web panel it gets, and may have
`open: true`: that panel then opens without a login. Make them under **Settings**, or with `shackhub user set`, not by hand.
`psk_reporter` also knows `heard_by: true`, which shows on a `world_map` who hears you (from mqtt.pskreporter.info),
and `server` and `heard_by_server`, both for tests.
