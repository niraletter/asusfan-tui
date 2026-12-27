# ASUS Fan TUI

A lightweight TUI for fan control and temperature monitoring on ASUS laptops, built in Rust.

![Screenshot](demo.gif "Screenshot")

## How it Works

`asusfan-tui` reads live temperatures and fan speed directly from `/sys/class/hwmon` (no `lm-sensors` dependency or shell subprocesses) and reads the active ASUS thermal profile from `/sys/firmware/acpi/platform_profile`. Manual fan speeds are sent directly to the Embedded Controller using [asus-fan-control-ec](https://github.com/Keyitdev/asus-fan-control-ec), and thermal profiles can be cycled via `asusctl` or `/usr/local/bin/asus-thermal-profile`.

## Keyboard Shortcuts

| Key | Action |
| --- | --- |
| `0` | Set fan speed to 0% |
| `1..9` | Set fan speed to 10%..90% |
| `+` / `-` | Step fan speed up or down by 5% |
| `A` | Set fan speed to automatic |
| `F` | Set fan speed to full (100%) |
| `P` | Cycle thermal profile (Quiet / Balanced / Performance) |
| `S` | Toggle temperature sorting |
| `Up` / `Down` or `j` / `k` | Scroll up / down |
| `PgUp` / `PgDn` | Scroll page |
| `?` | Show help window |
| `Esc` | Close help window |
| `Q` | Quit application |

## Tested Laptops

- ASUS Zenbook UX3404VA / Q410VA (13th-gen Intel)

## Getting Started

### Dependencies

#### 1. `asus-fan-control-ec`

Required for manual fan speed control on ASUS laptops without BIOS PWM support.

Clone, build, and run the read-only `fan-info` check first:

```bash
git clone https://github.com/Keyitdev/asus-fan-control-ec.git
cd asus-fan-control-ec
make
sudo ./asus-fan-control-ec fan-info
```

Verify that `Fan count` and `Fan speed reg` match your current fan speed. On Intel ASUS laptops, the AMD MMIO line may report `65535 rpm`, while the EC I/O port registers still work normally.

Install the binary and grant passwordless access to users in the `wheel` group so `asusfan-tui` can adjust speeds without prompting:

```bash
sudo make install
printf '%%wheel ALL=(root) NOPASSWD: /usr/local/bin/asus-fan-control-ec\n' | sudo tee /etc/sudoers.d/asus-fan-control-ec
sudo chmod 0440 /etc/sudoers.d/asus-fan-control-ec
sudo visudo -cf /etc/sudoers.d/asus-fan-control-ec
```

#### 2. Thermal Profile Switching (Optional)

Required only if you want to cycle ASUS thermal profiles with `P`. `asusfan-tui` tries `asusctl` first, then falls back to `/usr/local/bin/asus-thermal-profile` (or direct `/sys/devices/platform/asus-nb-wmi/throttle_thermal_policy` if writable).

- With `asusctl`: install from your distribution packages or [asus-linux.org](https://asus-linux.org/) and run `sudo systemctl enable --now asusd`.
- Without `asusctl`: install the `asus-thermal-profile` helper from [noctalia-asus-fan-control](https://github.com/niraletter/noctalia-asus-fan-control) and include it in `/etc/sudoers.d/asus-fan-control-ec`.

### Installing

#### Pre-built

Pre-built binaries are available on the [Releases](https://github.com/niraletter/asusfan-tui/releases) page. Download the archive, extract it, and run:

```bash
tar -xzf asusfan-tui-v0.2.0-x86_64-unknown-linux-gnu.tar.gz
./asusfan-tui
```

#### From Source

This project is written in Rust and built with Cargo:

```bash
git clone https://github.com/niraletter/asusfan-tui.git
cd asusfan-tui
cargo build --release
./target/release/asusfan-tui
```

## Troubleshooting

### Fan speed commands do not work

Make sure `/usr/local/bin/asus-fan-control-ec` is installed and your user can run `sudo -n /usr/local/bin/asus-fan-control-ec fan-info` without a password prompt.

### Changing thermal profiles also changes `powerprofilesctl`

By default, `power-profiles-daemon` watches `/sys/firmware/acpi/platform_profile` and syncs your system power profile whenever ASUS changes its thermal profile. To keep them independent:

1. Block `platform_profile` in `power-profiles-daemon`:

   ```bash
   sudo mkdir -p /etc/systemd/system/power-profiles-daemon.service.d
   printf '[Service]\nExecStart=\nExecStart=/usr/libexec/power-profiles-daemon --block-driver=platform_profile\n' \
     | sudo tee /etc/systemd/system/power-profiles-daemon.service.d/block-platform-profile.conf
   sudo systemctl daemon-reload
   sudo systemctl restart power-profiles-daemon
   ```

   Note: On Arch-based distros, the daemon path is `/usr/lib/power-profiles-daemon`.

2. If using `asusd`, stop it from changing CPU energy preference when switching thermal profiles:

   ```bash
   sudo systemctl stop asusd
   sudo sed -i 's/platform_profile_linked_epp: true,/platform_profile_linked_epp: false,/' /etc/asusd/asusd.ron
   sudo systemctl start asusd
   ```

## License

This project is licensed under the [MIT License](LICENSE). You are free to use, modify, and distribute it in accordance with the terms in `LICENSE`.

## Acknowledgements

`asusfan-tui` is inspired by [thinkfan-tui](https://github.com/karjonas/thinkfan-tui) and uses [asus-fan-control-ec](https://github.com/Keyitdev/asus-fan-control-ec) for direct Embedded Controller fan control.
