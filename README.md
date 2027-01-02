# ShackHub

**More than just Midi2CAT: one hub for the controllers, radios and
station of a shack, a club station or a contest station.**

ShackHub (formerly Midi2CAT) is a standalone bridge between physical MIDI
controllers, radios and the devices around them. It maps any MIDI input to any radio command (TCI, Hamlib rigctld,
Kenwood/Thetis/Yaesu CAT and Icom CI-V over TCP or serial, Hamlib rotctld
for antenna rotators, 4O3A Antenna Genius), MQTT message or REST call,
reports radios to Wavelog and logs QSOs there, and
sends radio state back to the controller: LEDs, LED rings and bars,
motor faders, scribble strips and 7-segment displays.

It runs as a service on macOS, Windows, Linux and Raspberry Pi and comes
with a web UI: live monitor, MIDI-learn, state view and profile editor.

![Overview: two radios, an X-Touch and the connection state](docs/images/overview.png)

> **Renamed:** Midi2CAT is now ShackHub. On first start ShackHub copies an
> existing Midi2CAT profile to its own settings folder, and
> `shackhub service install` replaces the old autostart entry. The MQTT
> bridge's default topic is now `shackhub` (set `topic: midi2cat` to keep
> the old one).

> **Status:** 1.4, with [FT8 and FT4](#ft8-and-ft4), a [CW skimmer](#cw-skimmer),
> [CW sending](#cw-sending) and [RTTY](#rtty-sending) in web panels. ShackHub is tested with
> Thetis, an FTX-1 and the Behringer X-Touch One and Universal; rotators and
> antenna switches so far with simulated devices only. RTTY sending is tested with
> Thetis and an FTX-1, but not yet in a QSO.
> The profile format is
> stable (`version: 1`); later releases update older profiles by themselves.
> New here? Start with [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md).
> Short answers with examples to copy are in [docs/HOW-TO.md](docs/HOW-TO.md),
> every setting is in [docs/PROFILE.md](docs/PROFILE.md).

## What it does

- **Controls:** jog wheels with per-mode step ranges and speed-dependent
  steps for all common encodings; faders and knobs with linear, log, exp or
  table curves and soft takeover; buttons as momentary or latching with
  short, long and double press; layers and shift buttons.
- **Feedback:** LEDs, LED rings and bars, motor faders, scribble strips,
  7-segment displays and LCDs always show the radio's real state; meters
  (S, power, SWR, ALC) and alarms as blinking LEDs.
- **Radios and station:** TCI (Thetis, ExpertSDR, AetherSDR, Zeus, …),
  Thetis ZZ, Kenwood, Yaesu CAT and Icom CI-V (TCP or serial), Hamlib
  rigctld and rotctld, 4O3A Antenna Genius and other antenna
  switches over MQTT or HTTP, N1MM Logger+ / DXLog.net, DX clusters,
  Wavelog, MQTT and HTTP (e.g. smart-home switches).
- **A second receiver:** an RTL-SDR stick or a HackRF gives any radio a waterfall, and CW and
  RTTY skimmers for the whole band, FT8 decodes and a second receiver to listen to.
- **Several radios:** a selector button moves one set of controls to the
  next radio; `sync` keeps radios on the same frequency and mode.
- **Automation:** macros, formulas, band-dependent automations.
- **CAT hub:** WSJT-X, Log4OM, fldigi and other Hamlib programs connect to
  ShackHub (rigctld protocol) and share the radios with the controllers.
- **Safety:** momentary-only PTT and tune, TX timeout, drive ceiling, TX
  interlock across radios, lock between PTT and antenna switches; no
  automation can transmit.
- **Web panels:** your own control panel in the browser, on a PC, tablet or
  phone, with meters, spectrum and waterfall, receive and transmit audio,
  band map, memories, rotator, antenna switch, QSO logging, DX cluster
  spots and a world map.
- **FT8, FT4, CW and RTTY:** work FT8 and FT4 from the first call to the log, send CW
  and RTTY text, and see who sends CW or RTTY on the band. No other program is needed.
- **Web UI:** devices with connection state, MIDI-learn, live monitor,
  state view, profile editor, command reference, accounts with roles.
- **Runs** on macOS, Windows, Linux and Raspberry Pi, with autostart.

Tested on hardware: Behringer X-Touch One and X-Touch Universal (USB and
Ethernet). Profiles for more controllers (X-Touch Mini, Hercules
DJControl, Arturia BeatStep, Akai MIDImix and APC mini, Novation Launch
Control XL and Launchpad Mini, Mackie Control surfaces, PreSonus
FaderPort, Elgato Stream Deck) are in [docs/CONTROLLERS.md](docs/CONTROLLERS.md);
those are not tested on hardware yet. Reports welcome.

## What's next

- Hardware tests of the controller profiles not yet tested, and signed
  installers for macOS and Windows.
- Later: Rhai scripts (`script:` in a profile only logs a note today).

Radio drivers are not ShackHub's focus: for a
radio ShackHub has no codec for, run Hamlib's rigctld and add it as a
`rigctld` endpoint: Hamlib keeps the radio drivers up to date.

## Download

Each [release](https://github.com/Fun4Hams/ShackHub/releases) has
installers and plain archives:

- **Windows:** `ShackHub-<version>-setup.exe`. Installs for your user, no
  admin rights needed, with a Start menu entry and, if you tick it, a start
  at login. ShackHub then lives in the tray. Uninstall in Windows Settings.
- **macOS (Apple silicon, M1 and later):** `ShackHub-<version>.dmg`. Drag
  ShackHub to Applications. It runs in the menu bar, not in the Dock. The
  app is not signed by Apple: the first start needs a right-click → Open. On
  an Intel Mac, build ShackHub from source.
- **Debian, Ubuntu, Raspberry Pi OS (64-bit):** `shackhub_<version>_amd64.deb`
  or `_arm64.deb`, installed with `sudo apt install ./shackhub_….deb`.
  Start it from the applications menu or with `shackhub`.
- **Archives** (`.zip`, `.tar.gz`): unpack and run `shackhub`. On macOS
  a downloaded program needs a right-click → Open the first time, or
  `xattr -d com.apple.quarantine shackhub`.

Start at login can also be set up later with `shackhub service install`
(see [Start automatically](#start-automatically)).

## Building

Install Rust (https://rustup.rs). On Linux you also need the ALSA and udev
headers (`libasound2-dev libudev-dev` on Debian/Ubuntu/Raspberry Pi OS).

```sh
cargo build --release
# without Elgato Stream Deck support (no libudev needed):
cargo build --release --no-default-features
```

## Trying it

The quickest start needs no file at all:

```sh
shackhub            # or: cargo run
```

Plain `shackhub` is the same as `shackhub run`, so a double-click on the
program starts it too.
Started that way (or from the Start menu, the macOS app or a menu entry)
it opens the web UI in your browser; starting it again while it runs just
opens the web UI of the running one (`--open` does the same from a
command line). While it runs, a tray icon (a menu bar icon on macOS) offers
*Open ShackHub* (the web UI) and *Quit ShackHub*, which stops it cleanly
like Ctrl+C; on Windows and Linux a click on the icon opens the web UI
right away. On Linux the icon needs a desktop with tray support; without one
(e.g. a Raspberry Pi without a screen) ShackHub runs as before. `--no-tray`
leaves it out.

On first start this creates an empty profile in your settings folder and
opens the web UI, where you add your controller and radio (Devices tab) and
assign controls with MIDI-learn (Mappings tab). The profile lives in
`~/Library/Application Support/ShackHub/profile.yaml` on macOS,
`%APPDATA%\ShackHub\profile.yaml` on Windows and
`~/.config/shackhub/profile.yaml` on Linux. Give a file name to use another
profile, for example one of the examples:

```sh
# list MIDI ports
cargo run -- ports

# show everything a controller sends (move every control once)
cargo run -- monitor --port "X-Touch"

# try the X-Touch One without a radio (put it into "CChgRel" mode first)
cargo run -- demo-xtouch-one

# run the bridge (see the comments in the example first),
# then open http://127.0.0.1:8737/
cargo run -- run examples/thetis-xtouch-one.yaml --verbose

# more examples in examples/, one per controller (see docs/CONTROLLERS.md)

# several controllers: give each surface its own name and use
# `surface: [usb_unit, eth_unit]` in mappings and feedback to drive both

# validate a profile
cargo run -- check examples/thetis-xtouch-one.yaml
```

## Radio commands

[docs/COMMANDS.md](docs/COMMANDS.md) lists the state keys for TCI (with the
extensions of Thetis, AetherSDR and Zeus), Kenwood/ZZ/Yaesu CAT, Icom CI-V, rigctld and rotctld (rotators), and
how to add your own commands (**Devices → the radio → Edit → Own commands**)
when a radio does something differently.

## Syncing radios

Two or more radios can follow each other, for example an SDR panadapter
that tracks the transceiver, or a second radio that stays on the same
frequency. A `sync` section in the profile copies values from one radio to
another:

```yaml
sync:
  # both ways: a change on either radio is copied to the other
  - keys: [radio.thetis.rx1.vfo.a.freq, radio.ftx1.rx1.vfo.a.freq]
    when: var.sync                    # only while SYNC is on (optional)
  - keys: [radio.thetis.rx1.mode, radio.ftx1.rx1.mode]
    when: var.sync
    map: { SAM: AM }                  # a mode the other radio lacks
  # one way: the FTX-1 follows Thetis, not the other way round
  # - { from: radio.thetis.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq }

mappings:
  - name: SYNC on/off                 # latching: press on, press off
    input: { surface: xtouch1, cc: 7 }
    control: { kind: button }
    action: { toggle: var.sync }
  # momentary instead, sync only while held:
  #   control: { kind: button, mode: momentary }
  #   action: { set: { key: var.sync, value: "{pressed}" } }

feedback:
  - { key: var.sync, output: { surface: xtouch1, led: { cc: 7 } } }
```

- Any value can be synced (frequency, mode, filter, NR, …) and `to:` can
  list several radios. Changes are copied wherever they come from: the
  radio's own knob, a controller, the web UI, the REST API or MQTT.
- The radios do not echo each other: a value the other radio already has is
  not sent again, and late answers while tuning do not pull a radio back.
- With `when:`, a rule works only while its condition holds. Switching it on
  copies the first radio's value to the others at once.
- PTT and TUNE can never be synced.

[examples/sync-thetis-ftx1-xtouch-one.yaml](examples/sync-thetis-ftx1-xtouch-one.yaml)
is a complete profile: an X-Touch One controls Thetis, and button 7 keeps
a Yaesu FTX-1 in step with it. Details:
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#39-sync-between-radios).


## An RTL-SDR stick as a second receiver

A radio such as the FTX-1 does not send its signal to the computer, so ShackHub can't show
a waterfall of it. An RTL-SDR stick beside it can: it gives the radio a spectrum up to
2.4 MHz wide, [CW](#cw-skimmer) and [RTTY](#rtty-skimmer) skimmers and [FT8](#ft8-and-ft4)
decodes that go on while you work on the radio, and a second receiver to listen to.

> **Protect the stick.** The power of a transmitter destroys it. Give it an antenna of its own,
> away from the transmitting one, or a switch that takes it off the antenna while you transmit.
> A splitter or T-piece is not enough. ShackHub can work such a switch, see
> [below](#a-receiver-on-an-antenna-switch), but only one that is wired to PTT is safe.

1. Install the **rtl-sdr** tools on the computer with the stick, and start `rtl_tcp`. If that is
   not the computer with ShackHub: `rtl_tcp -a 0.0.0.0`. It has no password, so
   only use it in your own network.
2. **Devices → Add radio or service → RTL-SDR stick**. Enter the address, for example
   `192.168.1.50:1234`, and choose the radio it goes along with.
3. **Panels → Edit**: add **Spectrum**, **CW skimmer**, **RTTY skimmer**, **FT8 decodes** or
   **Receive audio**; those of the stick have its name.

![Spectrum, CW and RTTY stations from an RTL-SDR stick beside an FTX-1](docs/images/panel-rtl-stick.png)

- **Follow:** the stick goes to the radio's frequency, and a click in its spectrum tunes the radio.
  The button **stick follows ftx1** (with your names) switches that off, and then the stick is tuned on its own.
- **Shortwave:** a stick with a tuner from 25 MHz needs help below that. The Nooelec NESDR SMArt
  **v5** and the RTL-SDR Blog V3 can do it by *direct sampling*, which is the default. The older NESDR
  SMArt (without "v5" on the label) needs a converter such as the Ham It Up: choose it under
  **Shortwave** and enter what it adds, usually 125 MHz.
- **Overload:** a stick has only 8 bits, so a strong station hides weak ones. The spectrum then
  says **Overload**, and the control **Input level** shows how much room is left. Lower the gain; with direct
  sampling, where the gain does nothing, use a filter against broadcast stations or a smaller antenna.
- **Frequency:** if stations are a little off, enter the **Frequency correction**. 1 ppm is 14 Hz on 20 m.
- **One program at a time:** `rtl_tcp` serves only one. ShackHub connects while a page shows the
  spectrum or a skimmer runs, and lets go a few seconds later.
- **Listening:** SSB, CW, AM and FM, also broadcast stations on VHF. **Modes** sets the mode while the
  stick is on its own; otherwise it has that of the radio. **Noise reduction** makes steady noise quieter; it takes steady tones,
  such as FT8, for noise too. **Squelch** mutes the sound until a signal is so many dB above
  the noise, 0 is off. Neither changes what the decoders hear.
- **FT8 and FT4:** the stick decodes what is up to 4.8 kHz above its frequency, whatever the
  mode is. While it follows a radio, click a station or **CQ** as on a radio's own control: the radio
  transmits, the stick listens again right after. Its control says which radio that is. Both have to be
  on the same frequency, so the stick can't answer while it is on its own.
- **Network:** 2.4 MHz takes about 40 Mbit/s. Choose a smaller width on Wi-Fi.

Tested with a Nooelec NESDR SMArt and an FTX-1. To try it without a stick, start
`cargo run --release --example rtl_stick` and use the address `127.0.0.1:1234`.

### A receiver on an antenna switch

A stick or a HackRF can be on a port of an [antenna switch](#antenna-switches), like a radio.
ShackHub then does two things:

- **An antenna for each band:** open the receiver under **Devices** and choose them there. The receiver
  gets it when its band changes, so an antenna you choose by hand stays until then. If a
  radio uses that antenna, the receiver waits until it is free, and it makes room when a radio wants its antenna.
- **Off while transmitting:** as soon as any radio transmits, the receiver is taken off its antenna, and gets it
  back a second after the end. PTT from ShackHub (panels, controllers, FT8, CW, RTTY, the CAT
  proxy) waits until the switch has done it, about half a second, and is refused if the switch
  does not do it within 6 seconds. If the switch reports its position, ShackHub relies on that.

> **This is not enough on its own.** ShackHub can't hold back PTT at the radio itself, such as the
> microphone, a key or a program with a connection of its own, and sees it only when the radio is
> already transmitting. Wire the PTT input of the switch to the PTT or TX GND output of the radio, so
> that the switch takes the receiver off by itself. HF VOX in a switch reacts only once there is power, so use
> it as a second line at most.

### HackRF One: all of shortwave in one picture

A HackRF does what the stick does, but receives up to 19.2 MHz at once. At that width two pictures
hold all of shortwave: 160 m to 20 m, and 17 m to 10 m. The amateur bands are marked, and a click
in one of them takes the radio there. ShackHub only receives with it; it has no code to transmit.

> **Protect the HackRF.** More than −5 dBm (0.3 mW) at its input destroys it. What is said
> about the stick's antenna above holds here even more.

1. Plug it into the computer with ShackHub. No other program is needed.
2. **Devices → Add radio or service → HackRF One**. Leave the address empty, and choose the radio it goes
   along with and the width.
3. Add its controls to a panel, as for the stick. A second **Spectrum**, zoomed in, shows one
   band while the first keeps the overview.

![All bands from 160 m to 17 m in one picture, with stations of 20 m below](docs/images/panel-hackrf.png)

- **On another computer:** start `shackhub hackrf --listen 0.0.0.0:1234` there, for example on a
  Raspberry Pi at the antenna, and enter its address under **Devices**. It has no password, so only
  use it in your own network. 19.2 MHz takes about 310 Mbit/s, 9.6 MHz half of that, and 2.4 MHz 40 Mbit/s.
  Other programs that can use `rtl_tcp` can connect too, one at a time.
- **Linux:** without root it needs a udev rule. Put this into `/etc/udev/rules.d/53-hackrf.rules`,
  then plug it in again:
  `ATTR{idVendor}=="1d50", ATTR{idProduct}=="6089", SUBSYSTEM=="usb", MODE="0660", TAG+="uaccess", GROUP="plugdev"`
- **Windows:** if ShackHub can't use it, install the *WinUSB* driver for it with [Zadig](https://zadig.akeo.ie).
- **Gain:** 24 dB to begin with. It can't set that itself: turn it up until the noise in the spectrum
  rises, and down when **Overload** appears. The amplifier and the power for an antenna stay off.
- **Weak signals:** it has 8 bits like the stick, for many more strong stations at once. A smaller width or a
  filter against broadcast stations helps. Strong stations can appear a second time, faintly, on the other
  side of the middle.
- **Computer:** the widest picture takes about a fifth of a processor core, and each decoder up to half
  of one. Choose a smaller width on a slow computer.
- **Range:** 1 MHz to 4.2 GHz.

Tried with a real HackRF One. To try it without one, start `cargo run --release --example rtl_stick`
and use the address `127.0.0.1:1234`.

## Formulas

A text that starts with `=` is a formula: it calculates a value from other
values. Formulas work in `set` values, sync rules, conditions (`when:`,
`on_when:`, `blink_when:`) and display texts:

```yaml
sync:
  # 2 m transverter with a 28 MHz IF: the IF radio follows the 2 m radio.
  - { from: radio.ic9700.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq, formula: "= value - 116000000" }

mappings:
  - name: Jump to the IF
    input: { surface: x1, cc: 7 }
    control: { kind: button }
    action: { set: { key: radio.ftx1.rx1.vfo.a.freq, value: "= {radio.ftx1.rx1.vfo.a.freq} + 455000" } }
  - name: Drive, at most 50 %
    input: { surface: x1, cc: 70 }
    control: { kind: absolute }
    action: { set: { key: radio.ftx1.tx.drive, value: "= round(value * 50)" } }

feedback:
  - text: "{= {radio.ftx1.rx1.vfo.a.freq} / 1000 :1} kHz|SWR {= round({radio.ftx1.tx.swr}, 1)}"
    output: { surface: x1, display: lcd }
  - key: radio.ftx1.tx.ptt
    output: { surface: x1, led: { cc: 0, blink_when: "= {radio.ftx1.tx.swr} > 2 and {radio.ftx1.tx.ptt}" } }
```

- `{key}` is the current value of a state key (`$radio` works inside);
  `value` is the incoming value: the control's value in a `set`, the copied
  value in a sync rule.
- Numbers (`1e6` too), text in quotes, `true`/`false`; `+ - * / %`, `^`
  (power), `== != < > <= >=` (text is compared without case), `and`/`&&`,
  `or`/`||`, `not`/`!`, parentheses. `+` joins text when one side is text.
- Functions: `min`, `max`, `abs`, `round(x)` or `round(x, decimals)`, `floor`,
  `ceil`, `trunc`, `sqrt`, `log10`, `ln`, `exp`, `clamp(x, lo, hi)`,
  `if(condition, a, b)`, `db(x)`, `number(x)`, `text(x)`, `has({key})`.
- In a display text write `{= formula}` or `{= formula :format}` with the
  formats `freq`, `int`, `0`…`3` and `db`.
- A formula that reads a key without a value has no result: a condition is
  false, a display shows `--`, a `set` does nothing. Mistakes in a formula
  are reported when the profile is checked. A sync rule with a formula works
  one way; add a second rule (e.g. `= value + 116000000`) for the way back.

## Band switching and automations

Every radio reports its band as `radio.<name>.rx1.band` (`160m` … `10m`,
`6m`, `4m`, `2m`, `70cm`, `23cm`), worked out from VFO A, also while you tune
with the jog wheel; outside the amateur bands it is empty. A sync rule sends
it to a 4O3A **Antenna Genius**, which then picks the antennas set up for
that band. An `automations` section runs actions when a value changes, e.g.
relays of a band-pass filter box over MQTT or HTTP:

```yaml
endpoints:
  ag: { kind: antenna_genius, address: "192.168.1.39:9007" }

sync:
  - { from: radio.ftx1.rx1.band, to: radio.ag.port.a.band }

automations:
  - name: Filter 40/30 m
    on: radio.ftx1.rx1.band          # the key to watch
    is: [40m, 30m]                   # only for these values (optional)
    when: "!var.manual"              # only while this holds (optional)
    do:
      - mqtt_publish: { endpoint: shack, topic: cmnd/bpf/Power2, payload: "ON" }
```

`do` takes the same actions as a button (set, toggle, cycle, raw, MQTT,
HTTP, macro), except `step`. An automation can never transmit: keys such as
`tx.ptt` and `tx.tune` are refused when the profile is checked.
`examples/band-antenna-switching.yaml` is a complete profile.

## Contest loggers (N1MM Logger+, DXLog.net)

A `logger` endpoint listens for the UDP broadcasts of N1MM Logger+ (and
DXLog.net, which sends the same format). It gives the radio state as the logger sees it (`radio1.freq`,
`radio1.mode`, `radio1.running` for run or S&P, …), the call being entered
(`entry.call`, `entry.grid`), the last logged QSO (`last.call`, `last.band`,
…), the number of QSOs logged since the start (`qsos`) and, with your
locator, the bearing to the station (`entry.bearing`, `last.bearing`). The
headings that N1MM Rotor asks for arrive as `rotor.az`, so a sync rule turns
a rotctld rotator:

```yaml
endpoints:
  n1mm: { kind: logger, my_locator: JN58td }   # listens on UDP 12060 and 12040
  rotor: { kind: rotctld, address: "127.0.0.1:4533" }

sync:
  - { from: radio.n1mm.rotor.az, to: radio.rotor.rot.target.heading, when: var.follow }
```

In N1MM+, open Config → Configure Ports, Mode Control, Winkey, etc. →
Broadcast Data, tick Radio, Contacts and Lookup, and enter the address of the
computer running ShackHub with port 12060. For the rotor, point N1MM Rotor at
port 12040. Several programs on one computer can listen to the same port.
`examples/logger-n1mm-rotator.yaml` adds an X-Touch One with a follow button
and the call, QSO count and heading on its display.

### Send QSOs to a logging program

With `send_to`, the panel control **Log QSO** (see [Log a QSO](#log-a-qso))
also sends QSOs to a logging program, beside Wavelog or without it. Each
program has a checkbox in the form.

```yaml
endpoints:
  n1mm:   { kind: logger, send_to: "192.168.1.20:2333" }
  log4om: { kind: logger, listen: off, send_to: "192.168.1.21:2333", send_as: adif }
```

| Program | `send_as` | In the program |
|---|---|---|
| N1MM Logger+ | `n1mm` (default) | Configure Ports… → WSJT/JTDX Setup: enable the UDP settings, port 2333 |
| Log4OM | `adif` | an inbound UDP connection of type ADIF, port 2333 |
| HRD Logbook | `adif` | QSO Forwarding: receive WSJT-X QSOs, port 2333 |
| DXLog.net | `adif` | Options → Broadcast → Receive broadcasts, with the same port; only for contests with the locator as the only exchange, and DXpedition logs |

`listen: off` is for a program ShackHub only sends to. These programs do not
confirm a QSO: ShackHub notices when no program listens on the port of a
computer that is on, and then keeps the form filled in, but not when a program
ignores the QSO or the computer is off. So check that the first one arrives.
Letters such as ü become ue. This was built after the programs' descriptions
and is not yet tested with the programs themselves.

## DX cluster spots

A `dx_cluster` endpoint logs in to a telnet DX cluster (DXSpider, CC Cluster,
AR-Cluster) or the Reverse Beacon Network. The **Spectrum** of web panels then
shows the stations spotted there at their frequencies. Point at a call to see
who heard it and when; click it to tune to it. The mode stays as it is.

```yaml
endpoints:
  dxcluster:
    kind: dx_cluster
    address: "cluster.example.org:7300"
    call: DL1ABC-2          # your callsign
    max_age_min: 30         # spots disappear after this time
    commands: ["sh/dx 50"]  # sent after the login: latest spots, filters
```

Most clusters take each callsign only once. If your logger is logged in to the
same one, use a number after the call, as above. The latest spot is also in `last.call`,
`last.freq`, `last.band`, `last.spotter` and `last.comment`, for displays.

### Send spots

Tick **Spots may be sent here** for the cluster (`send_spots: true`), then add
the control **Send spot** to a panel. Type the call and a comment; the
frequency is the radio's. The line that goes out is shown before you send it.
**Log QSO** gets a **Spot** button too, for the call typed there or logged last.

- With several clusters you choose for each spot where it goes. Most clusters
  pass spots on to each other, so one is enough unless yours are not linked.
- A spot goes out to the world under the callsign of the login and can't be
  taken back. Only accounts that may operate can send one; mappings and
  automations never can.
- ShackHub checks the call and that the frequency is in an amateur band. The
  same spot goes to a cluster only once in five minutes.
- Afterwards you see whether the cluster has shown the spot, or what it said.
  Some take spots only from registered users.

## Sharing radios with WSJT-X, Log4OM and fldigi (CAT proxy)

A `rigctld_server` endpoint makes ShackHub answer like Hamlib's `rigctld`.
Programs choose **Hamlib NET rigctl** and ShackHub's address; they share
the radio with the controllers and with each other, whatever connects
ShackHub to the radio (TCI, CAT, CI-V or Hamlib itself):

```yaml
endpoints:
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  wsjtx:  { kind: rigctld_server, listen: "127.0.0.1:4532", radio: thetis, allow_ptt: true }
  logger: { kind: rigctld_server, listen: "127.0.0.1:4533", radio: $radio }
safety: { interlock: true }
```

- Reads (frequency, mode, split, PTT, S-meter, power, SWR, …) are answered
  from what ShackHub already knows, so many programs never slow the radio
  down. Writes (frequency, mode, split, AF/RF gain, power, NR/NB/…) go to
  the radio like a control's.
- `radio: $radio` follows a selector: the program always works on the
  radio the selector button picked.
- **PTT** stays refused unless `allow_ptt: true`. The PTT timeout and the
  drive ceiling apply, and a program that keyed the radio releases it when
  it disconnects. With `safety: { interlock: true }` only one radio
  transmits at a time, whichever program, control or topic asks.
- `listen` defaults to `127.0.0.1:4532`. To serve other computers, listen
  on `0.0.0.0:<port>` and list the clients: `allow: [192.168.1.0/24]`.
- In the web UI: Devices → Add radio or service → *CAT proxy*. Its row
  shows the connected clients; the same is in the state keys
  `radio.<proxy>.clients` (count) and `radio.<proxy>.client_list`.

ShackHub does not need radio drivers for this. For a radio it has no codec
for, run Hamlib's `rigctld` for that radio and add it as a `rigctld`
endpoint; programs still connect to ShackHub. See
`examples/cat-proxy-station.yaml`.

## Wavelog

A `wavelog` endpoint does what WaveLogGate does, for several radios and
several Wavelog accounts at once:

- **Radio → Wavelog.** Each radio's frequency, mode and split (and its power
  if you give a formula) go to every account it is assigned to, at most once a
  second while you turn the dial, and again every 5 minutes so Wavelog keeps
  the radio. The QSO entry form and the bandmap then follow the radio.
- **Wavelog → radio (QSY).** Clicking a spot or a frequency in Wavelog tunes
  the radio you picked there.
- **Switching at runtime.** Which radio reports to which account is the key
  `assign.<radio>` (a comma list). The Overview shows each account as a
  button to switch it on or off; a controller button, an automation or MQTT can
  set it too.
- **Logging.** The **Log QSO** control of a [web panel](#web-panels) puts a
  QSO into Wavelog, see [below](#log-a-qso).

```yaml
endpoints:
  ftx1:   { kind: kenwood, dialect: yaesu, address: "192.168.1.20:4533" }
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  wavelog:
    kind: wavelog
    url: https://log.example.org          # /index.php is added
    accounts:
      dl1abc: { token: wl2_xxxxxxxx }      # API v2 key (scopes: see below)
      club:   { token: 0123456789abcdef }  # API v1 key (read+write)
    radios:
      ftx1:   { accounts: [dl1abc], name: "FTX-1", power: "= {radio.ftx1.tx.power}" }
      thetis: { accounts: [dl1abc, club] }
    qsy_listen: 127.0.0.1:54321           # default, as WaveLogGate; "off" turns QSY off
                                          # a second Wavelog entry needs its own port, e.g. 54322

mappings:   # a button moves the FTX-1 between the two accounts
  - name: FTX-1 to the club log
    input: { surface: xtouch, cc: 1 }
    control: { kind: button }
    action: { cycle: { key: radio.wavelog.assign.ftx1, values: [dl1abc, club] } }
```

Both Wavelog APIs work, chosen by the key: `wl2_…` keys use API v2 (token in
the Authorization header), other keys API v1, like WaveLogGate. **Test
connection** in the Devices tab checks every key: a v1 key needs read+write
rights, a v2 key the `radio:write` scope. To log QSOs, a v2 key also needs
`qso:write`, `station:read` and `lookup:read`, and for the log on a [world map](#world-map) `qso:read`; the test names what is missing.

For QSY, Wavelog's page in your browser calls `<cat_url>/<Hz>/<mode>`, where
`cat_url` is stored with each radio in Wavelog. ShackHub answers on
`qsy_listen` under `/<radio>`, e.g. `http://127.0.0.1:54321/ftx1`. With a v1
key ShackHub registers this address itself. With a v2 key, which cannot set
it, enter it in Wavelog's radio settings; the state key `cat_url.<radio>`
shows it. The default address only works in a browser on the computer that
runs ShackHub. For other computers, listen on `0.0.0.0:54321`, set `cat_url`
to an address they reach and set a `qsy_secret`, which then comes first in the
path. An HTTPS Wavelog page may not call plain `http://` on another
computer; serve the QSY port through your reverse proxy with HTTPS (see
below) in that case. A QSY never transmits: it only sets the frequency and
the mode.

### Log a QSO

Add the control **Log QSO** to a panel and choose the radio it is for. The
radio must be listed in the `wavelog` endpoint. You type the call and the
reports; ShackHub adds frequency, band, mode, power and the time in UTC.

- **While you type the call**, ShackHub asks Wavelog for the name, locator and
  country, and shows whether you worked the station before. When you leave the
  field, Wavelog also asks its callbook: HamQTH, or QRZ.com and others if you
  set them up in Wavelog's `config.php` (`$config['callbook'] = 'qrz';` with
  `qrz_username` and `qrz_password`).
- **Station location** lists all locations of all your Wavelog accounts. The
  browser remembers your choice for each radio and operator. If the location has another callsign than
  the operator, the panel warns you, because the QSO would go into the log of somebody else.
- **Mode** is taken from the radio. For a data mode the radio does not say
  which one it is, so choose FT8, RTTY and so on yourself.
- **Time:** the QSO begins when you type the call and ends when you log it.
- **When Wavelog cannot be reached**, the QSO waits in ShackHub, also over a
  restart, and is sent as soon as Wavelog answers again. The button
  **waiting** shows these QSOs, with the reason, to try again or delete. They
  are kept in a file next to the profile, `<profile name>.qsos.json`.
- **Open Wavelog** opens Wavelog's own entry page in a new tab with the call
  filled in.

**Who is that station?** The button **Look up** in **Log QSO**, **CW** and **RTTY**, and the small
**i** beside each callsign in the FT8 list and in the skimmers, open a card with links to the
station's page at QRZ.com and HamQTH, and to your Wavelog. The links need no login in ShackHub. If
Wavelog or a login for QRZ.com is set up, the card also shows name, country, locator, distance and
direction, and Wavelog adds whether you worked the station before. For a callsign in the spectrum, use the right mouse button,
or keep your finger on it. A plain click in the lists stays as it was: it tunes the radio or answers the station.

ShackHub can also ask QRZ.com itself, for what Wavelog does not know or when you
log without Wavelog. Enter your login under **Settings → QRZ.com**, or as
`qrz: { username: DL1ABC, password: "…" }` in the profile. QRZ.com gives most
data only to accounts with an XML subscription. For a call such as
`EA8/DL1ABC/P` only the name is filled in.

**Contest** opens the fields for a contest: its name as in ADIF, such as `ARRL-RTTY`, and the exchange
sent and received. With **Counts up** the one sent is a number that goes up with each logged QSO;
without it, it stays, such as an age or a zone. ShackHub keeps the contest and the number in a
file next to the profile (`profile.contest.json`), so they are the same in every window and on every
computer that uses this ShackHub, and also after a restart. The number goes up when the QSO is
logged, once, even if the connection is lost just then. To correct it, type another one. For the ARRL
RTTY Roundup, for example, choose `ARRL-RTTY`, type `001` and leave **Counts up** on. Each callsign
that [takes turns](#several-operators) here has its own number. The number is the same in
[CW sending](#cw-sending) and [RTTY sending](#rtty-sending), where `{nr}` in a message sends it. If a received number has the short N and T from CW, they are logged as 9 and
0: `2T` becomes 20. ShackHub checks no duplicates and writes no Cabrillo file; Wavelog
does that. Logging with a number is tested with a real Wavelog, but not yet in a contest.

Other logging programs, such as N1MM Logger+ and Log4OM, can get the QSO too,
see [Send QSOs to a logging program](#send-qsos-to-a-logging-program).

Logging needs the role operator or admin.

### Several operators

If several people with their own callsigns take turns at one ShackHub, enter the others under
**Settings → Your station → Taking turns**. Then the list **Operator** at the top of the page, and
of each panel opened alone, says who operates now, and switches it for every window:

- the callsign and locator, in FT8 and FT4, in `{mycall}` of CW and RTTY messages, and for PSK
  Reporter if that is on;
- the Wavelog station location in **Log QSO** and for FT8: the one chosen last for this operator,
  else one with their callsign;
- the contest and its number: each continues where they stopped.

Everyone with the role operator or admin can switch. It is refused while the radio transmits, while
FT8 is running, and as long as an FT8 QSO is not logged yet. QSOs that wait for Wavelog still go to
the station location they were logged for.

If each operator has a Wavelog account of their own, enter both accounts under **Devices** in the same
Wavelog entry, and both names, separated by a comma, as **Accounts** of the radio. The names of the accounts are up to you; what counts is the callsign of the
station locations in Wavelog. The radio then appears live in both accounts, whoever operates.

### Switching something over HTTP

A button can toggle a device with a plain URL (GET) or a POST. `{key:bool}`
puts in `true` or `false`, `{key:int}` 1 or 0:

```yaml
endpoints:
  home: { kind: http, base_url: "http://web.example.org:8383" }
mappings:
  - name: Light
    input: { surface: xtouch_one, cc: 34 }
    control: { kind: button }
    action:
      macro:
        - toggle: var.light
        - http_request:
            endpoint: home
            method: GET                      # the default is POST
            path: "/admin/item_change_value.html?item_path=HW.OG.Light1&value={var.light:bool}"
```

For a POST, use `method: POST`, give the parameters in `body`, and set
`headers: { Content-Type: application/x-www-form-urlencoded }` on the endpoint.
A device behind a login takes `username:` and `password:` on the endpoint
(HTTP Basic auth).
More examples (Tasmota, Shelly with read-back, Home Assistant with a token,
form posts, a fader as dimmer): [examples/http-smarthome-xtouch-one.yaml](examples/http-smarthome-xtouch-one.yaml).
A JSON body keeps its braces; only `{key}` placeholders are filled in.

In the web UI: **Devices → Add radio or service → HTTP service** (URL, login,
headers such as `Authorization: Bearer …`, values to read), and in a mapping
**Do: HTTP request** with **Switch first** set to e.g. `var.light1`.

### Reading values over MQTT

Enter the topics under **Devices → MQTT broker → Topics to read**, one per
line. `shack/antenna/state` on a broker named `home` then becomes the key
`mqtt.home.shack.antenna.state`, which a display, a light or a condition can
use. The **State** tab shows it with the first message.
[docs/COMMANDS.md](docs/COMMANDS.md#mqtt-broker-kind-mqtt) has examples.

## Web UI

While `shackhub run` is running, open <http://127.0.0.1:8737/>.

- **Overview:** connections of surfaces and endpoints, the radio's
  frequency, mode and TX state, recent messages.
- **Panels:** operate the radio in the browser and build your own control
  panels, see [Web panels](#web-panels).
- **Devices:** your controllers and radios, each with its connection state
  and, when it is not connected, the reason (for example the MIDI ports that
  were found, or the host address to set on an X-Touch in Xctl mode).
  Controllers that are plugged in but not set up yet are listed with an
  *Add* button; the X-Touch One and X-Touch Universal are recognised by
  their port name. *Add radio or service* covers TCI, Thetis ZZ CAT, Yaesu
  CAT, Kenwood CAT, Icom CI-V (network or serial port), Hamlib rigctld and rotctld, Antenna Genius, MQTT and HTTP;
  *Test connection* connects once and shows the radio's frequency before
  anything is saved. A short notice appears when a device connects or drops.
  After adding a controller that one of the examples covers (X-Touch One,
  X-Touch Universal, X-Touch Mini, FaderPort, APC mini, MIDImix, BeatStep,
  DJControl, Launch Control XL, Launchpad Mini, Platform M+, Stream Deck),
  its ready-made mappings and setup notes are offered for your radio
  (*Presets* on the controller does the same later).
  *Radio selector* picks the radios one set of controls switches between,
  shows and changes the active one, rewrites fixed radio names in mappings
  to `radio.$radio.…` on request, and learns the switch button.
  *Switch off* stops using a controller, radio or service without removing
  it: ShackHub does not connect to it, and its mappings do nothing until
  *Switch on*. In the profile this is `enabled: false` on the entry.
- **Mappings:** every mapping, with a *Press* button to test buttons.
  *Learn new mapping* waits for a control on your controller (turn knobs
  and wheels clockwise), guesses the control type and encoding, and adds
  the mapping, plus an LED or motor fader feedback, to your profile file.
  *Lights and displays* below it sets what your controllers show.
- **Automations:** what happens by itself when a value changes, and which
  values two radios keep the same.
- **Monitor:** MIDI in and out, state changes, protocol traffic, messages.
- **State:** all values; click one to change it.
- **Profile:** edit the YAML file, check it and apply it without a restart.
- **Settings:** access and accounts, your station, transmit limits (highest
  drive, PTT timeout, one radio at a time), antenna ports.
- **Commands:** a searchable list of every ShackHub key and the raw TCI,
  Thetis/Kenwood CAT, Yaesu CAT, Icom CI-V and rigctld commands; click a row to copy it.

| | |
|---|---|
| ![Devices tab with controllers, radios and the radio selector](docs/images/devices.png) | ![Adding a Yaesu radio: Test connection shows its frequency](docs/images/add-radio.png) |
| **Devices:** connection state and, when something is missing, why. | **Add radio or service:** *Test connection* before saving. |
| ![MIDI-learn: a jog wheel detected and mapped to the filter width](docs/images/mappings-learn.png) | ![The list of mappings](docs/images/mappings.png) |
| **Learn new mapping:** turn a knob, pick what it does. | **Mappings:** every mapping, with *Press*, *Edit* and *Delete*. |
| ![Monitor with MIDI and protocol traffic](docs/images/monitor.png) | ![Command reference filtered for rx1](docs/images/commands.png) |
| **Monitor:** MIDI in/out and what goes to the radios. | **Commands:** keys and raw commands with their values. |

The screenshots were taken with simulated radios (Thetis over TCI, an FTX-1
over Yaesu CAT) and a simulated X-Touch.

Changes keep the comments in your profile, and the previous version is saved
as `<profile>.yaml.bak`. Edits in another editor are applied as soon as the
file is saved. Surfaces and endpoints only reconnect when their settings
changed.

The UI listens on this computer only (`127.0.0.1:8737`). To reach it from
another device, pick *Whole network* under **Settings → Web UI access**: the
page shows the address to open elsewhere and moves to the new address at once.
The choice is saved in the profile as `server: { listen: "0.0.0.0:8737" }`.
On the command line, `--listen 0.0.0.0:8737` does the same and wins over the
profile; `--listen off` disables the UI.

### Accounts

Without accounts, anyone who can reach the web UI can operate the radio,
including PTT. Add accounts under **Settings → Accounts** (the first one must
be an admin; you stay logged in) or on the command line:

```sh
shackhub user set deti --role admin --tx     # asks for the password
shackhub user set guest --role viewer
shackhub user list
shackhub user remove guest
```

From then on everyone logs in. A **viewer** sees the state, meters and the
monitor; an **operator** can also change radio values and press mapped
buttons; an **admin** can do everything, including devices, mappings, the
profile and accounts. Keying the radio (PTT, tune) from the web UI or the
REST API also needs the account's **TX right**; letting go of PTT is always
allowed. The accounts are stored in the profile with Argon2 password hashes
(`users:`); controllers connected to the computer are not affected. A login
lasts 12 hours after the last use; a password change or removal ends the
account's other sessions.

**One panel for listeners.** A **listener** gets a single web panel, for
example for SWLs, and nothing else: no other panels, radios, settings or log.
It can't tune, transmit, log or record.

1. Make a panel with what they may see and hear: **Panels → New panel**, for
   example with a frequency, a spectrum, **Audio** and a skimmer.
2. **Settings → Accounts**: choose the role **Listener** and the panel. With
   **Open to everyone, without a login** the address alone is enough;
   otherwise give them the name and the password.
3. Send them the address shown there, `https://…/panel/<name>/`.

They hear whatever the radio is tuned to, so a receiver of its own, such as an
RTL-SDR stick, suits a public panel better than the radio you operate. Fields
that send, log or record are left out of the panel, so leave them off. At most
20 pages can listen at once; **Accounts** shows how many do now. Saving the
account again disconnects its listeners, and removing it ends the access.

### Remote access and HTTPS

ShackHub itself speaks plain HTTP. Over HTTPS browsers also allow the
microphone on phones and tablets, use Opus for audio and keep the screen on.
Add accounts first: whoever reaches the page can otherwise operate the radio.
Never forward ShackHub's port 8737 to the internet.

**With a reverse proxy** and a certificate of your own. The page uses relative
addresses only, so it also works on a subpath. nginx:

```nginx
location /shackhub/ {
    proxy_pass http://127.0.0.1:8737/;        # the trailing slash strips /shackhub
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;   # the live updates use a WebSocket
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $http_host;        # with the port, if it is not 443
    proxy_read_timeout 1h;
}
```

Apache 2.4.47 or newer, with the modules `proxy`, `proxy_http` and `proxy_wstunnel`
(`a2enmod` turns them on), in the `<VirtualHost>` of your HTTPS site:

```apache
# This holds for the whole site: check other proxies in it.
ProxyPreserveHost On
RedirectMatch ^/shackhub$ /shackhub/
ProxyPass        /shackhub/ http://127.0.0.1:8737/ upgrade=websocket timeout=3600
ProxyPassReverse /shackhub/ http://127.0.0.1:8737/
```

If ShackHub has a name of its own, such as `shackhub.example.org`, write `/` instead of
`/shackhub/` and leave out the `RedirectMatch`.

Caddy: `handle_path /shackhub/* { reverse_proxy 127.0.0.1:8737 }`. Keep
ShackHub on `127.0.0.1` then, so only the proxy reaches it, and add accounts:
the proxy makes the UI reachable from wherever the proxy is.

If the page loads but stays *offline* at the top right, the proxy does not pass
on the WebSocket (`Upgrade`) or the `Host` header.

**Without a proxy of your own**, Tailscale does it: a private network between your own devices. No port has to
be opened, and the certificate comes with it:

1. Install [Tailscale](https://tailscale.com/download) on the ShackHub computer
   and on the phone, tablet or laptop, with the same account.
2. On the ShackHub computer, run

   ```sh
   tailscale serve --bg 8737
   ```

   The first time it may ask you to allow HTTPS for your network. It then
   shows the address, `https://<computer>.<network>.ts.net`, and still works
   after a restart. ShackHub can stay on *This computer only*.
   If a Mac does not know the command, use
   `/Applications/Tailscale.app/Contents/MacOS/Tailscale` instead of
   `tailscale`.
3. Open that address on the other device and log in.

`tailscale serve status` shows what is served, `tailscale serve reset` ends
all of it. Do not use `tailscale funnel`: that opens the page to the whole
internet.

## Web panels

A control panel in the browser, on a PC, a tablet or an old phone. It works
like a controller: same mappings, same TX safety rules.

![A panel with frequency, meters, PTT, rotator, spectrum and waterfall, band map, memories and antenna switch](docs/images/panel.png)

![A panel to operate with: spots in the spectrum, receive audio, microphone, Log QSO and Send spot](docs/images/panel-operate.png)

ShackHub shows a ready-made panel for your radio in the **Panels** tab, with
spectrum and waterfall if the radio is connected over TCI. It is there as long
as you have no panel of your own. The controls need a login (**Settings → Accounts**), and PTT an account that may
transmit; viewers can only watch. PTT transmits while you hold it, and lets go
when you release it, leave the page or lose the connection.

**Build your own.** **Edit** (for admins) opens the panel editor, **New
panel** adds another panel. Add controls from the list (the field above it
searches: `volume`, `waterfall`; Enter adds the first), or drag them from
the list to their place. Drag them around on the panel (others swap with them or
make room) and pull the corner to resize. Click one to choose its label, color, what it does and what it shows; meters and
displays show live values while you edit. Ctrl (⌘ on a Mac) with C, X, V and Z
copies, cuts, pastes and undoes, also from one panel to another. Nothing
changes until you press **Save**.

| | |
|---|---|
| ![The panel editor with a selected meter](docs/images/panel-editor.png) | <img src="docs/images/panel-phone.png" alt="The same panel with its phone layout" width="260"> |
| **Editor:** drag, resize, and choose what a control does and shows. | **Phone:** an arrangement of its own, opened alone. |

**The controls:**

- **Buttons, switches, knobs, faders, displays, LEDs, meters** (bar or
  needle) for any key. A fader goes to where you click or tap, or drag its
  handle.
- **Keys on the keyboard:** a button can have one, for example the space bar
  for PTT. Frequency, knobs, faders and selectors have two, for up and down.
  They work while the panel is on screen and you are not typing in a field.
- **Frequency:** turn the mouse wheel over a digit, or swipe it up and down, to
  tune by that digit. + and − use the step of the mode, or a digit you
  clicked.
- **Step size:** 10 Hz to 10 kHz for + and − and for clicks in the spectrum on
  the same panel; **Auto** goes back to the step of the mode, and in the
  spectrum to what the zoom allows. The choices can be changed in the editor. A jog
  wheel follows it too if you tick that in its mapping.
- **Selector:** band, mode, radio or anything else with several choices.
  Choosing a band returns to the frequency and mode you last used on it.
- **Spectrum** with waterfall, for radios connected over TCI (such as
  Thetis) and [RTL-SDR sticks](#an-rtl-sdr-stick-as-a-second-receiver): click a signal to tune, or drag left and right to sweep along the
  band; the radio tunes along. With **CTUN** (Thetis) the spectrum stays where it is:
  drag the filter to move the frequency, or drag elsewhere to move the view when
  you have zoomed in. The slider, the mouse wheel or two fingers
  zoom. Nothing can be dragged while the radio transmits. ShackHub reads the
  signal only while a page shows it, at the sample rate set in the SDR
  software. At the top is the tuned frequency, or the one under the mouse while it is over
  the picture. With a [DX cluster](#dx-cluster-spots) it shows spots too. A click on a
  callsign tunes the radio and fills the callsign into **Log QSO**, **CW** and **RTTY**
  for this radio on the same panel. What you typed yourself stays.
- **Receive audio:** press **Listen** to hear the radio in the browser, see
  [Receive audio](#receive-audio).
- **CW skimmer:** who sends CW on the band, see [CW skimmer](#cw-skimmer).
- **RTTY skimmer:** the same for RTTY, see [RTTY skimmer](#rtty-skimmer).
- **CW sending:** text and stored messages in CW, see [CW sending](#cw-sending).
- **RTTY sending:** the same in RTTY, see [RTTY sending](#rtty-sending).
- **FT8 decodes:** what stations send in FT8 and FT4, see [FT8 and FT4](#ft8-and-ft4).
- **Microphone:** talk through the browser, see
  [Transmit audio](#transmit-audio).
- **Band map:** the segments of the band plan, your place on the band and your
  memories; click or tap to tune. Set your IARU region once under
  **Settings**.
- **Memories:** stores frequency, mode and filter under a name and recalls
  them on any of your radios.
- **Rotator:** a compass for a rotctld rotator. Click or drag to a direction
  and let go to turn there; **Stop** stops. **+ Save** keeps the current heading
  as a favorite, and a click on a favorite turns there. **Change** renames or
  deletes one. All rotators share the favorites.
  To find a direction, type a city, a country (in English or German), a locator or a
  callsign below the compass: you see bearing and distance from your locator under
  **Settings → Your station**. Nothing turns until you click **Turn to**, or
  **Long path** for the opposite way. `Paris, Texas` narrows a search down. Cities and
  countries work without internet; for any other place, such as a village,
  press Enter or click **Search OpenStreetMap**, which sends what you typed to
  OpenStreetMap. For a large country the bearing is to its middle.
  For a callsign press Enter: ShackHub takes the locator from Wavelog or QRZ.com, as far
  as they are set up. Without a locator, and for a call such as `EA8/DL1ABC`, the
  direction is a rough one, to the middle of the country, or of the call area in the USA,
  Canada, Australia and Asiatic Russia.
  The card **Who is that station?** has a button **Turn to** as well, if a
  rotator is on the same panel.
- **Antenna switch:** radios against antennas, for any number of both; a click
  connects. An antenna goes to one radio at a time. Add the switch under
  **Devices** first, see [Antenna switches](#antenna-switches).
- **Recorder:** records QSOs and plays announcements on air, see
  [Recordings and announcements](#recordings-and-announcements).
- **Log QSO:** logs a contact in Wavelog, N1MM Logger+, Log4OM and others, see [Log a QSO](#log-a-qso).
- **Send spot:** sends a spot to a DX cluster, see [Send spots](#send-spots).

### Receive audio

- **Radios over TCI** (Thetis 2.10.3.13 or newer, AetherSDR and others) need no
  setup.
- **Transceivers with USB sound**, such as the FTX-1: connect the USB port to
  the computer ShackHub runs on. Then choose the sound device under **Devices →
  Edit → Receive audio**. This works for CAT, CI-V and rigctld radios.

The ready-made panel then has an **Audio** control; on your own panel, add
**Receive audio** from the list. Its slider sets the volume in this browser
only; the bar below it shows the level the radio sends. The sound pauses while the radio transmits, and arrives a little later
than from the radio's own speaker.

If you hear nothing:

- **macOS** treats USB sound as a microphone. Allow ShackHub (or Terminal, if
  you start it there) under **System Settings → Privacy & Security →
  Microphone**. Windows has a similar switch under **Privacy → Microphone**.
- **Linux** often lets only one program use a sound device. If WSJT-X or another
  program has it, the panel says so.

### CW skimmer

ShackHub reads the Morse code of all stations on a band at once, and shows who they
are: with a radio connected over TCI that sends its signal data (IQ), such as Thetis, or with
an [RTL-SDR stick](#an-rtl-sdr-stick-as-a-second-receiver). With
any other radio whose sound ShackHub gets, such as an FTX-1 over USB, it reads
[what the receive filter lets through](#cw-from-a-radios-sound).

1. Add **CW skimmer** to a panel: **Panels → Edit**, it is in the list.
2. Tune to a band and press **Listen**.

![CW stations in a list and in the spectrum](docs/images/panel-cw-skimmer.png)

The list has the frequency, callsign, speed, strength (above the noise in 500 Hz) and what
was sent last. Stations that call CQ or for a contest are green. Click one to tune to it;
the radio goes to CW if it is in another mode. The callsigns are in the spectrum of the
same page too.

- **Every signal has a line** once its text can be read, marked "no call" until the callsign
  is known. **With callsign** hides the others.
- **A callsign appears** when it was read twice and came after DE, CQ, TEST or the like.
  That takes 10 to 30 seconds, and keeps most wrong ones out. A callsign can still be
  wrong, so listen before you call. It goes away after three minutes of silence. **Clear**
  empties the list, and whoever still sends comes back.
- **Your own callsign** is marked with "you", if you hear yourself with a second radio.
- **The frequency you are tuned to** is always read, on any band. In CW mode, what is sent
  there is above the list, also without a callsign.
- **It covers** the CW parts of the bands from 160 m to 70 cm too, as far as the radio sends
  them: with 192 kHz that is all of it on most bands.
  The part it searches is shown beside the number of stations. If some of the CW band is
  missing there, tune closer to the middle of it, or set the radio to a higher sample rate.
- **It runs** only while a page has it on, in one thread. If the computer is too slow, the
  control says so.
- **Wrong side?** If stations are not where the radio hears them, tick **Swap left and
  right** in the panel editor.

To try it without a radio, start `cargo run --release --example cw_band` and add a TCI radio
with the address `ws://127.0.0.1:50992`.

#### CW from a radio's sound

The radio needs sound in ShackHub, as for [Receive audio](#receive-audio), and has to be in CW,
USB or LSB.

- **The tuned station** is read along above the list, also without a callsign, about three
  seconds late. In CW only: that is the signal near the CW pitch.
- **The list** has all stations in the receive filter: with 500 Hz that is mostly one, with 3 kHz
  it is a small skimmer. Open the filter to see more.
- **The frequencies** need the CW pitch, which ShackHub reads from Yaesu and Icom radios, and
  takes as 700 Hz with others. They are right if the radio shows the frequency on which a tuned
  station sends, and not one that is off by the pitch.
- Turning the dial starts the reading again, and it stops while the radio transmits.
- Noise reduction, a notch or a sound that is too loud make it worse.

### CW sending

Send text and stored messages in CW. The radio or its software makes the code, so the
connection to ShackHub does not affect the timing. It works with radios connected over TCI, such as Thetis from
version 2.10.3.13, and with the Yaesu FTX-1.

1. Add **CW sending** to a panel: **Panels → Edit**, it is in the list.
2. Set the radio to CW, with break-in on.
3. Click a message, or type a text and press Enter.

![Sending CW, with a station picked from the CW skimmer](docs/images/panel-cw-sending.png)

- **What the tuned station sends** is at the top, also from callers up to 200 Hz beside the
  frequency. A click on a callsign fills it in, without tuning the radio. **Clear** empties the
  text. The radio has to be in CW. With a radio that sends its signal data (IQ) over TCI, such as
  Thetis, AGC, filter and noise reduction make no difference. Any other radio needs sound in
  ShackHub, as for [Receive audio](#receive-audio).
- **Stop** ends it at once. So does Escape, and PTT off.
- **Messages** can be changed in the panel editor, one in each line, such as
  `CQ = CQ CQ DE {mycall} {mycall} K`. `{mycall}` is your callsign from the profile, `{call}`
  and `{rst}` are what is typed in the panel. While something in the control has the focus,
  F1 to F12 send the first twelve.
- **What you sent** is listed, the last 20 texts with the time in UTC: below the rest if the
  control is high enough, else behind **History**. A click copies one
  into the text field, where you can change it; nothing is sent until you press **Send**. The
  arrow keys up and down in the text field go through them too. The list is kept in this browser.
- **A click in the CW skimmer**, or on a callsign in the spectrum, on the same panel fills in the callsign, here and in **Log
  QSO**. **Log QSO…** opens the log form with callsign and report.
- **It is transmitting:** it needs the right to transmit, and antenna lock, interlock and PTT
  timeout hold for it as they do for PTT. A radio that is not in CW gets no text.
- **Thetis** keys the radio from its PC, as from its own CWX window. That window need not be
  open: closing it stops Thetis' keyer, so ShackHub starts it again before each text, by
  changing the speed by 1 WPM and back. If Thetis never reports that it transmits, ShackHub
  cancels the text and says so, so that it can't go out later. If the code sounds wrong,
  send the same text from CWX: if that is wrong too, the cause is not ShackHub. With a Hermes
  Lite 2, dits and dahs can run together if **TX Latency** (Thetis setup, **HL2 Options**) is
  too high: at 30 WPM, up to 10 ms was fine and the usual 20 ms was not.
- **FTX-1:** a text has at most 50 characters and goes through text memory 5, whose content
  is overwritten. The next text has to wait until the last one is sent.

To try it without transmitting, start `cargo run --release --example cw_contest` and add a TCI
radio with the address `ws://127.0.0.1:50995`. DL5AB calls CQ in a contest there, and SP9XYZ
answers yours.

A button on a controller sends a message too, see
[Buttons for messages, Stop and FT8 bands](#buttons-for-messages-stop-and-ft8-bands).

### RTTY skimmer

The same for RTTY. Nearly everyone sends with 45.45 baud and 170 Hz shift. Add **RTTY
skimmer** to a panel, tune to a band and press **Listen**.
So far it has only been tested with simulated stations, not on a real band.

![RTTY stations in a list and in the spectrum](docs/images/panel-rtty-skimmer.png)

- **The frequency** is that of the upper tone (mark), as in DX clusters. Stations that send
  the tones the wrong way round are read as well.
- **Reversed tones** are noticed, and written at the end of the line. With **Other speeds**
  on, so are 50 and 75 baud and 425 and 850 Hz shift. That takes about three times the
  computing power, and hardly anyone sends like that, so it is off at first.
- **A click** tunes the radio so that you hear the upper tone at 2125 Hz, as programs for
  RTTY expect it, and sets DIGL unless the radio is in LSB or DIGL already. Radios with a
  mode for RTTY are tuned to the upper tone itself. The way the station sends is set in
  **RTTY sending** too, or the usual one again.
- **Radios without IQ data**, such as an FTX-1 over USB: it reads what the receive filter lets
  through, as for [CW](#cw-from-a-radios-sound). The radio has to be in LSB, USB, a data
  mode or its own RTTY mode.
- **Signals without a callsign** are listed as "no call" once their text can be read, such as
  weather reports or the middle of a QSO. **Signals** at the top counts everything it can
  read. If that stays at 0 although you hear RTTY, try **Other speeds**.
- **Not readable** signals sound like RTTY, but there is no text in them. Most are encrypted.
  Others use another speed or shift, so try **Other speeds** once.
- **The frequency you are tuned to** is always read, on any band. What is sent there is above
  the list, also without a callsign.
- **It covers** the bands from 160 m to 70 cm too, without the parts for CW, as far as the
  radio sends them to ShackHub. The mouse
  on **stations, signals** shows from where to where it searches.

To try it without a radio, start `cargo run --release --example cw_band rtty`, as above.

### RTTY sending

Read the tuned station and answer it, with text and stored messages. ShackHub makes the
tones itself (AFSK, usually 2125 and 2295 Hz) and sends them as transmit audio, as for
[FT8](#ft8-and-ft4). So the radio needs transmit audio in ShackHub: over TCI, or with a
sound device chosen for it under **Devices**.
It is tested with Thetis and an FTX-1, but not yet in a QSO on the air.

1. Add **RTTY sending** to a panel: **Panels → Edit**, it is in the list.
2. Set the radio to DIGL or LSB (DATA-L with Yaesu), without speech processor.
3. Set **TX level** so that the radio reaches its power with little or no ALC. RTTY is sent at
   full power without pauses, so stay below what your radio allows for that.
4. Click a message, or type a text and press Enter.

![RTTY: the received text, messages and what was sent](docs/images/panel-rtty-sending.png)

- **What the tuned station sends** is at the top: tune so that its upper tone is at 2125 Hz, by
  a click in the **RTTY skimmer** for example. A click on a callsign fills it in, here and in
  **Log QSO**. **Clear** empties the text.
- **Stop** ends it at once. So does Escape, and PTT off.
- **Messages and what you sent** work as in [CW sending](#cw-sending). `{nr}` is your
  exchange in a contest, from **Exch**. A number counts up when the QSO is logged, see
  [Log QSO](#log-a-qso).
- **TX level** is kept for each radio and band, and is the same as for FT8.
- **Speed, shift, tones and reversed** are for sending and for what is read at the top.
  Usually leave them at 45.45 baud, 170 Hz, 2125 Hz and not reversed: **Defaults** appears if
  they are not, and sets them back. So does a restart of ShackHub. With 425 Hz or more, open
  the receive and transmit filters of the radio so that both tones fit through, or use the
  tones from 1275 Hz.
- **It is transmitting:** it needs the right to transmit, and antenna lock, interlock and PTT
  timeout hold for it as they do for PTT. A text has at most 200 characters, about 35 seconds.

To try it without transmitting, start `cargo run --release --example rtty_radio` and add a TCI
radio with the address `ws://127.0.0.1:50994`. A station there calls CQ and answers you.
With `-- 75 850 reverse` at the end it sends in another way.
It has sound only, so the skimmers and the spectrum show nothing for it.

A button on a controller sends a message too, see
[Buttons for messages, Stop and FT8 bands](#buttons-for-messages-stop-and-ft8-bands). The settings are `radio.sdr.rtty.baud`, `.shift`, `.tone` and `.reverse`.

### Buttons for messages, Stop and FT8 bands

For the X-Touch One and the X-Touch there are ready-made buttons: **Devices**, **Presets** next to
the controller, then "messages, Stop and FT8 bands". They are added to the mappings you have.
They have been tested with simulated radios only, not with the controllers.

| | X-Touch One (CC) | X-Touch |
|---|---|---|
| CQ, my call, TU 73, Again? | 11 to 14 | F1 to F4 |
| Previous and next FT8 band | 15, 16 | F7, F8 |
| Stop transmitting | 17 | STOP |

Already used one of them? Change the button in the **Mappings** tab with **Learn**, and the light in
the feedback below. The texts are there too. For any other controller:

```yaml
- input: { surface: pads, note: 1 }
  control: { kind: button }
  action: { set: { key: radio.sdr.text.send, value: "CQ CQ DE {mycall} K" } }
- input: { surface: pads, note: 2 }
  control: { kind: button }
  action: { set: { key: radio.sdr.ft8.band, value: "next 80m 40m 20m" } }
- input: { surface: pads, note: 3 }
  control: { kind: button }
  action: { set: { key: radio.sdr.tx.stop, value: "true" } }
```

- **`text.send`** sends in CW, or as RTTY in DIGL. In LSB and other voice modes nothing goes out.
  `cw.send` and `rtty.send` send in that one mode only.
- **`ft8.band`** and `ft4.band` take `next`, `previous` or a band such as `20m`. `next` goes through
  the bands from 160 to 10 m, or only through those behind it. From elsewhere on a band it first
  goes to that band's FT8 frequency. During an FT8 QSO and while transmitting it stays.
- **`tx.stop`** ends CW, RTTY, FT8, tuning and PTT of that radio.

### FT8 and FT4

ShackHub decodes FT8 and FT4 itself; no other program or virtual audio cable is
needed. It also works stations, from the first call to the log.

1. The radio needs sound in ShackHub, as for [Receive audio](#receive-audio).
2. Add **FT8 decodes** to a panel: **Panels → Edit**, it is in the list.
3. Choose a band from the list next to the mode, and press **Decode**. The radio goes
   to the usual frequency there, in DIGU, with a filter wide enough for all stations.

![Decoded FT8 messages, with the calls in the spectrum](docs/images/panel-ft8.png)

**RX level** shows how loud the radio's sound is, on the scale of WSJT-X. About 30 dB without
strong signals is good, 15 to 80 dB works. If it says "too low" or "too loud", change the level at
the radio (often a menu entry for the USB output) or in the computer's sound settings:
ShackHub cannot repair it afterwards.

After each period (15 s in FT8, 7.5 s in FT4) the list shows the time in UTC, the
strength in dB, the seconds a signal came late, its audio frequency and the
message. CQ calls are green, and **CQ only** hides the rest. The **Spectrum** on the same
panel shows the calls at their frequencies for 90 seconds; a click on one leaves the
radio on the frequency where you hear them all.

#### Work stations

![Two FT8 QSOs at once](docs/images/panel-ft8-qso.png)

You need a web UI account with the right to transmit, your callsign and locator
under **Settings → Your station**, and a radio that takes sound from ShackHub, as for
[Transmit audio](#transmit-audio). **Before the first call, set the level with a dummy load:** press
**Call CQ** and turn **TX level** down until the ALC stays near 0. That works while it transmits,
and ShackHub keeps the level for each radio and band. ALC (Yaesu and Icom), power and SWR are
shown next to it while it transmits, as far as the radio reports them; otherwise look at the radio's own meter.

1. Set the audio frequency to transmit on with **TX**, or press **Free** for a gap
   between the others.
2. Click a message to call its sender, or press **Call CQ**. ShackHub sends the
   reports and the 73 at the right time, and answers the strongest station if you
   called CQ. What you send is yellow in the list and marked **TX**, messages to you are red.
3. **Halt TX** stops at once and switches PTT off, also if no QSO is running. **Stop**, which
   ends decoding, does the same. If the radio still reports that it transmits, ShackHub
   repeats "PTT off" until it stops. For a controller or Stream Deck, map a button to
   `radio.<name>.ft8.halt`; in the panel editor it is **Halt FT8**.
4. With **Auto log**, which is on at first, a complete QSO is logged by itself. Without it, a
   window comes up with the QSO: check it, add a name or a comment, and press **Log QSO**. It goes to the station location you chose in
   [Log QSO](#log-a-qso), else to the active one in Wavelog, and to the other
   programs there.
   A message at the top of the page tells you when a QSO is complete and when it is
   logged, or why not. A green line in the list stays. QSOs that are not logged yet are
   kept when ShackHub restarts.

- **It listens closely** for messages to your callsign, and at the frequency of the station
  you work. Such messages are read a few dB weaker than others.
- **It gives up** after sending a message 6 times without an answer (**Give up after** sets
  this number for calls, reports and RR73 alike), after 10 CQs, and when the station answers
  someone else. FT8 has no official number: each program has its own.
- **It does not transmit** when the radio was tuned, is not in USB or DIGU, or in split;
  when the signals heard say that the computer's clock is wrong; or when no panel is
  connected (a message on air is finished first). The PTT time limit, the
  interlock and the antenna lock count as well.
- **Several QSOs at once:** choose up to 4. Each is a signal of its own next to the
  first one, so they share the power: two at once are 6 dB weaker each, four 12 dB. Of 100 W
  each of four gets 6 W, which many stations that you hear can't hear any more: with **1 QSO**
  you mostly get more of them into the log. Use drive that keeps the transmitter linear. Many consider this bad manners on the usual FT8
  frequencies; it is meant for a frequency of your own, for example on an expedition.
- **Auto CQ** calls CQ again after each QSO, and **Auto call** answers CQ calls, the
  strongest first. It leaves out stations worked on this band in this mode (as Wavelog
  and ShackHub know them), those that did not answer in the last 10 minutes, and
  calls such as `CQ DX`. It gives up a station that is not heard any more after three
  calls. Who answers late, after ShackHub gave up, or while you work someone else still
  gets an answer. Both switches are off after a start of ShackHub, and stop 30 minutes
  after you last did something in the panel (**Stop after** offers up to 4 hours). The
  time left is next to the switches; click on it to start it again. The
  panel then shows when and why it stopped. **Halt TX** is red as long as anything may
  be sent. Other pages may be opened, reloaded or
  closed meanwhile, as long as one that may transmit stays open. You are responsible for what your station
  sends: check what your licence says about automatic operation, and stay at the
  radio.

**Even or odd slot.** When you answer a station, ShackHub sends in the slot after the one the station used:
nothing else would work. For **Call CQ** and **Auto CQ** you can choose: **CQ in even slots** (in FT8 those that begin at
:00 and :30) or **CQ in odd slots** (:15 and :45). **Auto** takes whichever comes first. Two stations at one place on the
same band should use the same, or each one covers what the other wants to hear. Change it now and then
too: you never hear who sends while you do. After a QSO in the other slots, the next CQ goes back to the chosen ones.
The line with the next message says which slots are in use.

#### Contests in FT8 and FT4

In the ARRL International Digital Contest and the WW Digi Contest, stations exchange locators
instead of reports. Choose the contest in the list next to **Call CQ**, which says **No contest**
at first, and everything else goes as usual:

| Who called CQ sends | Who answers sends |
|---|---|
| `CQ TEST DL1ABC JN58` | `DL1ABC K1XYZ FN42` |
| `K1XYZ DL1ABC R JN58` | `DL1ABC K1XYZ RR73` |

In WW Digi it is `CQ WW`. If a station sends a report all the same, it gets one. The QSO is logged with the
name of the contest and both locators as the exchange. In a contest **Auto CQ** and **Auto call** are off and there is one
signal at a time: the rules want an operator who starts each QSO. ShackHub does not tell you yet if you worked a
station before on another mode of the same band, which the ARRL contest counts only once. Contest
stations use frequencies of their own; look them up in the rules and store them as
memories with `FT8` or `FT4` in the name.

You can answer a `CQ TEST` also without choosing a contest. It is then logged without one.

To try all this without a radio, start the simulated one with
`cargo run --example ft8_radio` (or `… ft8_radio -- contest`) and add a TCI radio with the address
`ws://127.0.0.1:50991`. Its stations answer.

- **The frequencies** are those of WSJT-X 3.0.2 for your IARU region (under
  **Settings**), with those for expeditions below. Memories with `FT8` or `FT4` in
  their name are in the list too. When you switch between FT8 and FT4, the radio follows
  if it is on one of the usual frequencies. Not all are allowed in every country.
- **PSK Reporter:** ShackHub can tell [pskreporter.info](https://pskreporter.info/pskmap.html)
  which stations you hear, so that they see how far they get, and you see what your
  antenna does. Switch it on under **Settings → PSK Reporter**, or with
  `psk_reporter: { enabled: true, antenna: "Dipole, 10 m up" }`. It is off at first,
  because everyone can see your callsign, locator and antenna there. It reports while
  messages are decoded, every five minutes, and each station once an hour unless it changes
  band or mode. The FT8 control shows how many reports were sent; the service does not
  confirm them. The simulated radio is never reported.
- **The clock** of the computer ShackHub runs on must be right to about a second.
  The panel says so when most signals seem late or early.
- A period in which you tuned or transmitted is left out.
- ShackHub decodes while a page has it switched on, also while you look at
  another tab. It uses one processor core for a moment after each period.

### World map

![World map with the stations heard now and those in the log](docs/images/world-map.png)

Add **World map** to a panel to see where the stations are:

- **Heard** (large dots with the callsign): what the FT8, CW and RTTY controls **on the same page** decode.
  A white point in the middle means that the station is in your log.
- **Spots** (triangles): what your [DX clusters](#dx-cluster-spots) report.
- **Logged** (small dots): the stations in your Wavelog log, each once with its latest QSO. **my callsign** takes the
  station locations with the callsign of the operator, **all callsigns** everything the API keys give. ShackHub
  reads the log once and after that only what is new. When a QSO arrives there, a line runs from you to the station.
  To see only your latest QSOs, switch the other kinds off and choose **log: last hour**.
  A key for Wavelog's API v2 needs the scope `qso:read` for this.

- **Hears me** (diamonds with a fine line): who received your FT8, FT4 and other reported signals, with the report in dB on the mouse,
  how many they are and how far the farthest is. It comes from PSK Reporter and is off at first: switch on
  **Show on the world map who hears me** under **Settings → PSK Reporter**, or `psk_reporter: { heard_by: true }`. ShackHub then
  stays connected to mqtt.pskreporter.info and asks for the callsign of the operator, so the service knows that callsign and your internet
  address. Reports appear some seconds to minutes after you transmit. This also works for what another program, such as WSJT-X,
  transmits with your callsign. Data from PSK Reporter by Philip Gladstone. Live spots from
  [mqtt.pskreporter.info](http://mqtt.pskreporter.info) by Tom Fanning M0LTE.

- **Antenna** (orange): where your antenna points, if you have a rotator and your locator is set, with the
  direction in degrees. Choose beside it how wide the beam of your antenna is. While it turns, a dotted line shows where to.
  A gray beam is the last known direction of a rotator that is not connected.

The color of a station is the band. The dark part is where it is night.
Click a station for its card with name, distance and direction, and **Turn to** if a rotator is on the same panel.
**Around me** puts you in the middle: each station is then in its true direction and distance. Zoom with the
mouse wheel, two fingers or **+**, and drag to move.

The row above the map filters it: what is shown, **Not worked yet** (hides the stations that are in your log), how long ago, the
mode, **Radio's band**, and a click on one band shows only that one. The browser remembers the choice. On a small
control the row is behind **Filter**.

A place comes from the locator, if the station sent one or Wavelog has one. Otherwise it is **about** the middle of the
country, or of the call area in large countries. Stations with the same place are spread a little. The map needs your own
locator under **Settings → Your station** for you and the directions. It needs no map service; the
outline is from Natural Earth. [Listeners](#accounts) see no logged stations, not who hears you and not where you are.

### Weather warnings

ShackHub can warn you of thunderstorms and storms, so that you can bring mast and rotator into a safe position in time. Add
**Weather warnings and wind** under **Devices → Add radio or service**. Your locator under **Settings → Your station** needs six
characters for this. It works in Germany; at the coast and the border a part of your locator's square has to be in Germany.

- **On every page** a bar appears as soon as the Deutscher Wetterdienst (DWD) warns of a thunderstorm or of a storm (from level 2
  of 4), also hours ahead. **Park rotator** sends the park command to your rotator: watch it until it is there. **Hide** takes the
  warning away in this browser; a new or changed one shows again.
- **The control Weather** shows all warnings with their text, wind and gusts of the nearest weather station, and the strongest
  gust expected within 24 hours.
- **For automations** there are values such as `weather.weather.warning.thunderstorm`, `weather.weather.warning.storm` and
  `weather.weather.gust`, with the name of the device in the middle, see [COMMANDS.md](docs/COMMANDS.md#weather-kind-weather).

**Never rely on it alone.** A storm can come without a warning, and the internet can fail just then. ShackHub says "No weather
data" in that case, which is no all-clear. Parking a rotator helps against wind. Against lightning only antennas that are
disconnected and grounded in time help. ShackHub turns nothing by itself.

The warnings are from the [Deutscher Wetterdienst](https://www.dwd.de/), fetched every 5 minutes through
[Bright Sky](https://brightsky.dev/). That service learns the square of your locator (about 5 km) and your internet address.

### Propagation

Add **Propagation** under **Devices → Add radio or service**, and then the control of the same name to a panel. It shows solar flux,
K and A index, sunspots, X-rays, and how good the bands are by day and by night. Radio blackouts and magnetic storms appear while
they last. Keep the mouse on a value to read what it means. The data is from [NOAA](https://www.swpc.noaa.gov/) and from
[N0NBH, HAMQSL.com](https://www.hamqsl.com/solar.html); both learn your internet address. The conditions of the bands are
general ones, not for your place.

### Webcams

![A camera control with the antenna, turn buttons and stored positions](docs/images/webcam.png)

See on a panel where the antenna on the mast or roof points. Add the camera under **Devices → Add radio or service →
Camera**, and then **Camera** to a panel, for example beside the rotator.

- **Reolink**: enter the address of the camera, such as `http://192.168.1.60`, with user name and password. For a
  recorder (NVR) enter its address, once for all its cameras. Then click the **Camera** control in the panel editor and choose
  in the list **Camera**, which shows all cameras of the recorder by name. HTTP or HTTPS must be switched on in the port
  settings of the camera or recorder. Battery cameras and some small models have no such address. If the camera can turn,
  the control gets buttons for direction and zoom and its stored positions: store one for each antenna in the Reolink app.
- **Other makes with ONVIF**: most cameras and recorders know this standard. Enter the address with the ONVIF port, such as
  `http://192.168.1.60:8000`; the port is in the network settings of the camera, where ONVIF often must be switched on first. Some makes
  want a user of its own for ONVIF. As with Reolink, a recorder needs one entry for all its cameras, and turning and
  stored positions come from the camera. If it has no still pictures, ShackHub takes its video and needs FFmpeg for that (see below).
  For a Reolink choose **Reolink** instead: over ONVIF, Reolink recorders can hide the names of the cameras and that they turn.
- **Cameras by address**: if a camera has no ONVIF, enter the address of a JPEG picture or an MJPEG stream. It is in the manual of the camera, often called
  "snapshot" or "CGI". Basic and digest login both work. For turning, enter the addresses from the manual.
- **Cameras with RTSP only**: enter the address, such as `rtsp://192.168.1.70:554/stream2`, as another camera. ShackHub needs the
  program [FFmpeg](https://ffmpeg.org/download.html) for this, version 5 or newer, on the computer it runs on: `winget install Gyan.FFmpeg` on Windows,
  `brew install ffmpeg` on a Mac, `sudo apt install ffmpeg` on a Raspberry Pi. Start ShackHub again afterwards. Converting the video takes
  processor time while somebody looks, so choose the camera's small stream, often called "sub" or "second stream".
  The first picture can take some seconds.

Click the picture to see it large and in full resolution. Hold a button to turn the camera; it stops when you let go, and also when
the connection breaks. If no new picture arrives, the old one turns dark and shows its time.

ShackHub fetches the pictures itself and only while somebody looks. So the browser doesn't get the camera's
address or password, and it also works from outside through your [reverse proxy](#remote-access-and-https). Use an account of its own in the
camera. [Viewers](#accounts) see the cameras that are on a panel but can't turn them, other cameras of a recorder are for admins only; listeners see no cameras.

### Transmit audio

Talk into the microphone of the computer you have the panel open on. The
**Microphone** control is on the ready-made panel and in the editor's list.

1. **Radios over TCI** need no setup. For a **transceiver with USB sound**,
   choose its sound device under **Devices → Edit → Transmit audio**, and set
   the radio itself to take its modulation from USB (a menu setting; often it
   is also what the DATA modes use).
2. Press **Turn on**, and allow the browser to use the microphone. The control
   shows **Ready**. Nothing is transmitted yet.
3. Press PTT on this panel or on a MIDI controller: **On air**. Set the level
   with the slider so that the bar stays out of the red, and watch the ALC of
   the radio.

The gear button opens the sound settings: which microphone, noise reduction, bass,
middle, treble and compressor. **Test recording** records five seconds and
plays them back as the radio would get them, without transmitting. Use
headphones or a headset if you can; a laptop's own microphone picks up the room.
If the radio's own compressor or equalizer is on as well, turn one of the two
down. The settings are kept in this browser.

- Browsers allow the microphone only on the computer ShackHub runs on
  (`http://localhost:8737`), or over HTTPS. ShackHub has no HTTPS of its own
  yet; [Remote access and HTTPS](#remote-access-and-https) shows two ways to
  add it. On a phone, add the control to the phone layout in the editor.
- The account needs the TX right. One page at a time can have its microphone on
  for a radio.
- If the page, the network or the microphone drops out while you talk, PTT is
  released after at most two seconds.
- Your microphone is not used when another page or program (WSJT-X, MQTT)
  keys the radio.

### Recordings and announcements

Record whole QSOs, or announcements such as a CQ call that go on air at the press of a button.
Add **Recorder** to a panel: **Panels → Edit**, it is in the list.

![The recorder, and a button with an announcement](docs/images/panel-recorder.png)

**Record:** choose **Radio** (what the receiver hears), **Microphone** (that of this browser) or
both, and press **Record**. With both, the microphone is recorded all the time, not only while you transmit.
The recording gets the time (UTC), radio, frequency and mode as its name; ✎ gives it another one.

**Play:** choose **Play here**, **On air** or both, and press ▶. **On air** switches PTT on, transmits
the recording and switches PTT off again; ■ stops it. It is off again whenever you load the page. The slider beside
it sets the level for this radio: watch the ALC. What goes on air may take up to 5 minutes. The radio
needs sound from ShackHub, as for [Transmit audio](#transmit-audio), has to be in a voice mode or DIGU/DIGL,
and in an amateur band. The account needs the TX right.

**A button for an announcement:**

1. Record it with **Microphone** alone, and give it a short name with ✎, such as `CQ 40m`.
2. **Panels → Edit**: recordings of up to a minute are in the list, such as **Transmit “CQ 40m”**. The button
   can have a key on the keyboard, and is lit while on air. Press it again to stop.

For a MIDI controller or a Stream Deck, set `radio.<name>.sound.play` to the name of the recording:

```yaml
- input: { surface: pads, note: 4 }
  control: { kind: button }
  action: { set: { key: radio.sdr.sound.play, value: "CQ 40m" } }
```

If you rename a recording, change its buttons too. A new announcement under the old name works
at once: delete the old one first.

**Import and export:** ⤓ saves a recording as a WAV file. **Import** takes WAV, MP3, M4A and whatever else your
browser can read; you can also drop files on the recorder.

- Recordings are on the computer ShackHub runs on, in the folder `profile.recordings` next to the profile, for
  all operators. An hour takes 170 MB, or 350 MB with both sides: the radio is on the left channel
  and the microphone on the right.
- A recording goes on while you look at another tab. It ends when you choose another panel or close the page, and after 4 hours. What was recorded is kept.
- For the microphone the browser needs HTTPS or `http://localhost`, as for [Transmit audio](#transmit-audio).
- In some countries you have to ask the other station before you record it, or play it on air.

### Audio over a slow connection

Over [HTTPS](#remote-access-and-https), audio is compressed with Opus in both directions: about 26 kbit/s
instead of 390 (receive) and 770 (transmit). This needs Chrome or Edge 94,
Firefox 130 (not on Android) or Safari 26, or newer; others get the
uncompressed sound. Without HTTPS browsers offer no Opus. On the ShackHub
computer itself the sound stays uncompressed. To choose yourself, set **Sound**
of the **Receive audio**, **Microphone** or **Recorder** control in the panel editor to *Opus*
or *Uncompressed*.

### Antenna switches

A 4O3A Antenna Genius is a device type of its own. The
[antenna matrix](https://github.com/Fun4Hams/antenna-matrix), a switch to build
yourself for up to 8 radios and 8 antennas, speaks the same protocol: add it as
an Antenna Genius, its radio ports are `a` to `h`. Or add it as an **Antenna
switch over MQTT or HTTP**, enter the address of your broker or of the switch,
and press **Read names and settings from the switch**: that fills in the
antennas, the topics or paths, and the radios with the same name in ShackHub.
Press it again after you changed the names on the switch.

Any other switch that
listens to MQTT or HTTP, a 4x4 for example, goes in like this:

1. **Devices → Add radio or service**, type **Antenna switch over MQTT or
   HTTP**. Enter the address of your MQTT broker (`mqtt://…`) or of the switch
   itself (`http://…`).
2. Set the number of ports and of antennas; any size works, such as 2x6
   or 6x4. Pick the radio or receiver on each port and name the antennas.
3. Enter what the switch listens to. `{port}` and `{antenna}` stand for the
   numbers, so with the topic `shack/antenna/{port}/set` ShackHub sends `3` to
   `shack/antenna/1/set` to connect port 1 to antenna 3, and `0` to disconnect
   it.
4. If the switch reports its position, enter where. The panel then also
   follows changes made at the switch, and PTT waits until it has confirmed.
5. **Panels → Edit**: **Antenna switch** is in the list, ready to use.

`examples/antenna-switch-mqtt.yaml` is such a profile for a 4x4 switch. For
buttons on a controller, set `radio.<switch>.port.<n>.ant` to the antenna's
number. A switch that needs something else, such as one topic for each relay,
can still be worked with automations on a variable.

**Antenna switches and PTT.** ShackHub doesn't switch an antenna port while
its radio transmits, and doesn't key the radio while its port is being
switched. Radios on the ports of a switch in **Devices** or in a panel's
antenna switch count by themselves; for other switches you work from a controller or an automation, name the ports and their
radios under **Settings → Antenna switches and PTT**. A radio's own PTT
(microphone, foot switch) can't be blocked from here, so keep the switch's own
lockout.

**Phones and tablets.** **Phone** and **Tablet** in the editor give those
screens an arrangement of their own, with fewer controls if you like. **Open
alone** shows a panel at its own address, `/panel/<name>`, without the rest of
the page: bookmark it on an old phone and use that as a small control unit.
**Full screen** hides the browser as well (iPhones do not allow it; install
the panel there, see below). The
screen stays on only over HTTPS; otherwise set that in the device. To reach
ShackHub from another device, see **Settings → Web UI access**.

**Install it as an app.** ShackHub, or a single panel with **Open alone**, can
have its own icon and a window without the address bar:

| Browser | How |
|---|---|
| Chrome or Edge on a computer | the install icon in the address bar, or **Install** in the browser's menu |
| Chrome on Android | menu → **Add to Home screen** → **Install** |
| Safari on iPhone and iPad | **Share** → **Add to Home Screen** |
| Safari on a Mac | **File** → **Add to Dock** |

This needs HTTPS, see [remote access](#remote-access-and-https), or the
ShackHub computer itself (`http://localhost:8737`). Over plain HTTP you
usually get only a bookmark. The app is the same page: ShackHub has to run
and be reachable, and updating ShackHub updates the app. On an iPhone it asks
you to log in once more. If you want both, install the panels first: once
ShackHub itself is installed, some browsers open a panel in it instead of
offering to install it.

Panels are stored in the profile, see
[web panels](docs/ARCHITECTURE.md#36-feedback-state--midi).

## Start automatically

```sh
shackhub service install                         # start now and at every login
shackhub service install /path/to/profile.yaml   # the same with another profile
shackhub service uninstall
```

This is a launchd agent on macOS (log in `~/Library/Logs/shackhub.log`), a
systemd user service on Linux (`journalctl --user -u shackhub -f`; on a
Raspberry Pi without a desktop login also run
`sudo loginctl enable-linger $USER`), and a scheduled task at logon on
Windows. Without a file name it uses the default profile; with one, move
the profile to its final place first: the service uses its full path.

## License

Copyright (C) 2026 Fun4Hams

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version. See [LICENSE](LICENSE).

The FT8 and FT4 decoder, [mfsk-core](https://github.com/jl1nie/mfsk-core), is
under version 3 only, so the programs built with it are as well. It is a port of the
decoders of WSJT-X by Joe Taylor, K1JT, and others.
