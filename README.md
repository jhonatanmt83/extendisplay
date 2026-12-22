# Extendisplay

Use a Windows or Ubuntu laptop as an extra display and pen tablet for a Mac, over the local network. No account, no subscription, no cable.

> [!WARNING]
> Experimental. It creates the display with a **private macOS API** that Apple can change at any time, and its encryption libraries have **no independent audit**. Use it on networks you trust.

## What works

| Feature | Details |
|---|---|
| Extended display | 1920x1080 at up to 60 fps, hardware H.264 on both sides (on Linux, the processor decodes if the graphics card cannot) |
| Pen | Position, pressure and tilt, seen by Mac apps as a real tablet |
| Touch | One finger clicks and drags, two fingers scroll, and the palm is ignored while the pen is near |
| Connection | The laptop finds the Mac by itself; a 6-digit code is needed only the first time |

Not supported: HiDPI, sound and USB connections. The pen's side button is coded as a right click but has not been confirmed on real hardware.

In one test over Wi-Fi with Windows, a frame took about 10 ms from its capture on the Mac until the laptop handed it to the screen. That excludes the delay of the screen itself.

## Requirements

- **Mac:** developed on macOS 27 with Apple silicon. Other versions are untested.
- **Laptop:** developed on Windows 11 (x64) and Ubuntu 24.04 (x64), with a Galaxy Book2 Pro 360.
- **To build:** a recent Rust toolchain on the Mac, which builds the Mac and Windows programs. The Linux program is built on the Linux laptop.

## Install

**1. On the Mac**, build and install the menu bar app:

```sh
scripts/create-signing-identity.sh   # optional: keeps the macOS permissions between builds
scripts/install.sh
open /Applications/Extendisplay.app
```

macOS asks for these permissions:

| Permission | Why |
|---|---|
| Screen recording | To send the image of the extra display |
| Accessibility ("Device Control and Data Access" on macOS 27) | To move the pen and the mouse |
| Local network | To let the laptop find the Mac |

Open the app again after allowing screen recording.

**2. For a Windows laptop**, build the program, also on the Mac:

```sh
rustup target add x86_64-pc-windows-msvc
cargo install cargo-xwin
cargo xwin build --release -p viewer --target x86_64-pc-windows-msvc
```

Copy `target/x86_64-pc-windows-msvc/release/viewer.exe` to the laptop. It needs no installation.

**For an Ubuntu laptop**, build and install it there. It needs Ubuntu 24.04 or later:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libgstreamer1.0-dev \
  libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-bad gstreamer1.0-libav
scripts/install-linux.sh
```

It adds **Extendisplay** to the applications menu, only for your user.

**3. Connect.** Open the program on the laptop, choose your Mac and type the code from the Mac's menu bar icon. Next time, one click is enough. Press Esc to leave the display.

## If something fails

| Problem | Try this |
|---|---|
| The Mac is not in the list | Check that both use the same network, then choose **My Mac is not listed** and type the address from the Mac's menu |
| "Another version: update both programs" | Build and copy both programs from the same commit |
| The menu says "Pen off" | Allow the Accessibility permission, then quit and open the app again |
| The menu says "Too many wrong codes" | Quit and open the Mac app to get a new code |
| On Linux, the image is slow | Run `~/.local/bin/extendisplay` in a terminal. If it says that the processor decodes, check that `vainfo` lists `VAProfileH264High` with `VAEntrypointVLD` |
| Windows Defender blocks the program | It is not signed, and Defender has flagged a build as `Bearfoos.A!ml`, a machine-learning detection. Only allow a file that you built yourself |

## Security

- The first connection uses the code with SPAKE2 and Noise `XXpsk0`. Later ones use Noise `IK` with the saved keys.
- Five wrong codes close pairing until the Mac app starts again. Known computers can still connect.
- The Mac only accepts connections from local network addresses.
- A paired computer sees the extra display and can control the pointer inside it. Pair only computers that you control.

## How it is organized

| Crate | Purpose |
|---|---|
| `host` | Mac app: menu, pairing, streaming and pen input |
| `viewer` | Windows and Linux app: search, decoding, pen and touch |
| `protocol` | Messages, encryption, saved keys and discovery |
| `virtual-display-poc` | The only code that touches the private display API |
| `capture-poc` | Screen capture and H.264 encoding |
| `pen-injection-poc` | Tablet events for macOS |

The `-poc` crates started as proofs of concept, and the host uses them as libraries.

```sh
cargo test --workspace
crates/host/run.sh --pattern   # runs the host in the terminal with a moving test image
cargo run -p protocol --example replay -- STREAM.h264 123456   # a host without a Mac
```

## License

[MIT](LICENSE)
