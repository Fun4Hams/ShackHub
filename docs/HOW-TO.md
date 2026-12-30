# How do I …?

Short answers with examples. Most of it can be clicked together in the web UI, and
the answer says where. The same as text goes into the **Profile** tab; change the
names there: `sdr` is the radio, `x1` the controller, `shack` the MQTT broker. If your
profile already has a section such as `mappings:`, add only the lines below it.
Every setting is explained in [PROFILE.md](PROFILE.md).

- [Show a value from MQTT](#show-a-value-from-mqtt)
- [Switch something over MQTT](#switch-something-over-mqtt)
- [Show the radio in Home Assistant or Node-RED](#show-the-radio-in-home-assistant-or-node-red)
- [Read a value from a device over HTTP](#read-a-value-from-a-device-over-http)
- [Use one button for two things](#use-one-button-for-two-things)
- [Give controls a second function with a Shift button](#give-controls-a-second-function-with-a-shift-button)
- [Stop a fader from jumping, or turn it round](#stop-a-fader-from-jumping-or-turn-it-round)
- [Limit the power and the transmit time](#limit-the-power-and-the-transmit-time)
- [Switch the antenna with the band](#switch-the-antenna-with-the-band)
- [Let two radios follow each other](#let-two-radios-follow-each-other)
- [Turn the antenna with a button](#turn-the-antenna-with-a-button)
- [Make a light blink when the SWR is high](#make-a-light-blink-when-the-swr-is-high)
- [Work a panel with the keyboard](#work-a-panel-with-the-keyboard)
- [Switch one panel between several radios](#switch-one-panel-between-several-radios)
- [Let two operators take turns](#let-two-operators-take-turns)
- [Lay out a panel for the phone](#lay-out-a-panel-for-the-phone)

## Show a value from MQTT

1. **Devices → Add radio or service → MQTT broker**: enter the topic under
   **Topics to read**, for example `shack/antenna/state`.
2. Open the **State** tab. After the first message there is a key such as
   `mqtt.shack.shack.antenna.state`: `mqtt`, the name of the broker, the topic.
3. In the panel editor, add a **Display**, **LED** or **Bar meter** and enter the key.

On a controller: **Mappings → Lights and displays → Add light or display**. Press
the button whose light you want after **Press it**, enter the key under **Value**,
and choose when it is lit. As text, a light that is on while antenna 1 is in use,
and a display:

```yaml
feedback:
  - key: mqtt.shack.shack.antenna.state
    output: { surface: x1, led: { cc: 20, on_when: "mqtt.shack.shack.antenna.state == 1" } }
  - text: "Antenna|{mqtt.shack.shack.antenna.state}"
    output: { surface: x1, display: lcd }
```

## Switch something over MQTT

In **Mappings**, choose **Do: Publish MQTT**. As text:

```yaml
mappings:
  - name: Antenna 2
    input: { surface: x1, cc: 21 }
    control: { kind: button }
    action: { mqtt_publish: { endpoint: shack, topic: shack/antenna/set, payload: "2" } }
```

A switch that goes on and off with each press. `var.light` remembers the state:

```yaml
mappings:
  - name: Light
    input: { surface: x1, cc: 22 }
    control: { kind: button }
    action:
      macro:
        - toggle: var.light
        - mqtt_publish: { endpoint: shack, topic: shack/light/set, payload: "{= if({var.light}, 'ON', 'OFF')}" }
```

## Show the radio in Home Assistant or Node-RED

**Devices → your MQTT broker → Edit → Send ShackHub's values to the broker.** As text:

```yaml
endpoints:
  shack:
    kind: mqtt
    url: "mqtt://192.168.1.10:1883"
    bridge:
      publish: ["radio.*"]
      commands: ["radio.sdr.rx1.vfo.a.freq"]
```

Every value of the radio then has a topic, such as
`shackhub/radio/sdr/rx1/vfo/a/freq`. Only what is listed under `commands` can be
set from there, by sending to `shackhub/set/radio/sdr/rx1/vfo/a/freq`.

## Read a value from a device over HTTP

```yaml
endpoints:
  amp:
    kind: http
    base_url: "http://192.168.1.20"
    poll:
      - { name: temperature, path: /api/status, json: /temp, interval_ms: 2000 }
```

The key is `http.amp.temperature`. For an answer such as
`{"pa": {"temp": 41}}`, `json` is `/pa/temp`.

## Use a radio command that ShackHub doesn't know

For example the zoom of the Thetis display over CAT. **Devices → the radio →
Edit → Own commands → Add a command**, with the key `display.zoom`, the text to
send `ZZPZ{value:int}`, the same as the radio's report, and `ZZPZ` to ask for
it. As text:

```yaml
endpoints:
  thetis:
    kind: kenwood
    address: "127.0.0.1:13013"
    dialect: zz
    commands:
      - { key: display.zoom, set: "ZZPZ{value:int}", update: "ZZPZ{value:int}", query: ZZPZ }
```

The key `radio.thetis.display.zoom` then works in mappings, panels and displays
like any other. The placeholders are in [COMMANDS.md](COMMANDS.md#your-own-commands).

## Use one button for two things

Make two mappings for the same button, one with **Acts on: Short press**, one with
**Long press**:

```yaml
mappings:
  - name: Mute
    input: { surface: x1, cc: 30 }
    control: { kind: button, on: short, long_ms: 1000 }
    action: { toggle: radio.sdr.mute }
  - name: Next mode, held for a second
    input: { surface: x1, cc: 30 }
    control: { kind: button, on: long, long_ms: 1000 }
    action: { cycle: { key: radio.sdr.rx1.mode, values: [LSB, USB, CWU] } }
```

`long_ms` is where a long press begins. Use the same in both; without it, it is 500.

## Give controls a second function with a Shift button

One button sets `var.shift` while it is held. The other mappings have it under
**Only while**: `!var.shift` for the first function, `var.shift` for the second.

```yaml
mappings:
  - name: Shift
    input: { surface: x1, cc: 40 }
    control: { kind: button }
    action: { set: { key: var.shift, value: "{pressed}" } }
  - name: Volume
    when: "!var.shift"
    input: { surface: x1, cc: 70 }
    control: { kind: absolute }
    action: { set: { key: radio.sdr.volume } }
  - name: Drive, with Shift
    when: var.shift
    input: { surface: x1, cc: 70 }
    control: { kind: absolute, range: [0, 100], takeover: pickup }
    action: { set: { key: radio.sdr.tx.drive } }
```

## Stop a fader from jumping, or turn it round

With `takeover: pickup` a fader or knob without a motor does nothing until it
passes the present value. `invert: true` swaps its two ends. In the mapping form
these are the two boxes next to **Curve**.

```yaml
mappings:
  - name: Volume
    input: { surface: x1, cc: 71 }
    control: { kind: absolute, takeover: pickup, invert: true }
    action: { set: { key: radio.sdr.volume } }
```

## Limit the power and the transmit time

**Settings → Transmit limits.** As text:

```yaml
safety:
  max_drive: 50          # percent, whoever asks for more
  ptt_timeout_s: 180     # seconds; ends what ShackHub keyed
  interlock: true        # only one radio transmits at a time
```

## Switch the antenna with the band

**Automations → Add automation.** As text:

```yaml
automations:
  - name: Beam on 20, 15 and 10 m
    on: radio.sdr.rx1.band
    is: [20m, 15m, 10m]
    do:
      - mqtt_publish: { endpoint: shack, topic: shack/antenna/set, payload: "1" }
```

For a switch whose position ShackHub should also show and protect while you
transmit, use **Antenna switch over MQTT or HTTP** under **Devices**, see
[Antenna switches](../README.md#antenna-switches).

## Let two radios follow each other

**Automations → Keep values the same → Add**, **Both ways**, one key per line. As text:

```yaml
sync:
  - keys: [radio.sdr.rx1.vfo.a.freq, radio.ftx1.rx1.vfo.a.freq]
    when: var.sync
  - keys: [radio.sdr.rx1.mode, radio.ftx1.rx1.mode]
    when: var.sync
```

`when: var.sync` lets a button with `toggle: var.sync` switch it on and off.

## Turn the antenna with a button

On a panel, the **Rotator** compass has favorites: **+ Save** keeps the current
heading under a name, and a click turns there. The panel editor offers the compass
once a rotator is set up under **Devices**. A button on a controller:

```yaml
mappings:
  - name: Beam to Japan
    input: { surface: x1, cc: 31 }
    control: { kind: button }
    action: { set: { key: radio.rotor.rot.target.az, value: "35" } }
```

## Make a light blink when the SWR is high

**Mappings → Lights and displays**, field **Blinks while**. As text:

```yaml
feedback:
  - key: radio.sdr.tx.ptt
    output: { surface: x1, led: { cc: 64, blink_when: "radio.sdr.tx.meter.swr > 2" } }
```

## Work a panel with the keyboard

In the panel editor, select the control and click into **Key on the keyboard**
and press the key. Buttons
and switches have one key, the frequency, knobs and faders one for up and one for
down. In the file these are `hotkey: space`, `key_up: arrowup` and
`key_down: arrowdown`.

## Switch one panel between several radios

1. **Devices > Radio selector**: tick the radios and press *Save radios*. A
   radio that you connect later has to be ticked here too.
2. In the panel editor add the ready-made control *Radios*, or set *When used*
   of a selector to *Switch radios*. If a radio is missing in the list, the
   editor offers to add it.
3. Write `$radio` in the keys of the other controls where the name of the radio
   was, such as `radio.$radio.tx.cw`. A key with a fixed name, such as
   `radio.ftx1.tx.cw`, always stays on that radio, whatever is selected.

If a choice does nothing, look at the *Monitor* tab: it says which radio is
missing in the selector.

## Let two operators take turns

For two people with their own callsigns and one ShackHub:

1. **Settings → Your station**: enter the callsign and locator of the first one.
2. Below it, under **Taking turns**, enter the callsign of the second one and press
   *Add*.
3. For Wavelog, each callsign needs a station location. If they are in different
   Wavelog accounts, enter both accounts under **Devices**.

The list **Operator** at the top of the page, and of a panel opened alone, now says
who operates, and switches the callsign, the station location and the contest
number. In the file, `station` is the one who operates now:

```yaml
station: { call: DL1ABC, grid: JN58 }
operators: [{ call: DL2XYZ, grid: JN58 }]
```

What else changes with the operator, and when it can't be switched, is in the
[README](../README.md#several-operators).

## Lay out a panel for the phone

Open the panel editor and switch it to **Phone** or **Tablet**. Each has its own
arrangement, and only the controls you place there appear on that screen.
