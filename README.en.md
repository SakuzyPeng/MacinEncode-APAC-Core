# MacinEncode APAC Core

[简体中文](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/README.md) · **English**

`mapac-enc` encodes **WAV, RF64 or LPCM CAF** files to discrete-channel **Apple Positional Audio Codec (APAC)** audio. It writes **CAF, M4A or MP4** and prints a JSON report to stdout. The independent Rust encoder runs on Windows, Linux and macOS without the Apple SDK. You can also call the Rust libraries directly.

The default is single-pass, high-quality VBR. You can set a target average bitrate for the whole track. The encoder detects transients in each channel, switches between long, transition and eight-short windows, selects shared ICS, CAC and TNS as needed, and omits fully silent elements. The companion [MacinDecode APAC Core](https://github.com/SakuzyPeng/MacinDecode-APAC-Core) decodes APAC and inspects its bitstream.

**Blind listening for 0.3.0 covered six comparisons.** The listener could not distinguish 0.3.0 from 0.2.0. In both 7.1.4 trials, the listener felt the cello blended slightly better with the ensemble in the reference. The [validation report](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results-v0.3.0.md), [command reference](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/cli.md) and [library guide](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/library.md) are in Chinese.

## Contents

- [What you can do with it](#what-you-can-do-with-it)
- [Getting the CLI](#getting-the-cli)
- [Your first encode](#your-first-encode)
- [Bitrate and playback options](#bitrate-and-playback-options)
- [Platform support](#platform-support)
- [Before you start](#before-you-start)
- [Using the Rust libraries](#using-the-rust-libraries)
- [Validation](#validation)
- [Documentation](#documentation)
- [License](#license)

## What you can do with it

- **Preserve speaker positions and sample rate** for mono, stereo, 5.1, 7.1, 7.1.4, 9.1.6 and 22.2 audio.
- **Set a target average bitrate** across all channels with `--bitrate`. File encoding then takes two passes.
- **Enable independent playback from refresh packets** with `--preroll`. Use `--fast-start` to put the index before the audio in M4A and MP4.
- **Process long recordings** in blocks. RF64 input and MP4 output can exceed 4 GiB.
- **Check the output** using the JSON report, which lists channel mapping, input peak, valid frames, start and end trimming, actual bitrate and file size.
- **Integrate the encoder** at packet level with the core library or at file level with the I/O library.

## Getting the CLI

Build from source with **Rust 1.98.0**. Rustup selects this version automatically from `rust-toolchain.toml`.

```sh
git clone https://github.com/SakuzyPeng/MacinEncode-APAC-Core.git
cd MacinEncode-APAC-Core
cargo build --release --locked -p mapac-enc
```

The default executable path is `target/release/mapac-enc`, or `target/release/mapac-enc.exe` on Windows. If you set `CARGO_TARGET_DIR`, look in its `release` directory.

## Your first encode

Open a terminal in the executable directory and replace `input.wav` below with the path to your PCM file.

**Windows PowerShell**

```powershell
.\mapac-enc.exe --version
.\mapac-enc.exe "input.wav" -o output.m4a
```

**macOS / Linux**

```sh
./mapac-enc --version
./mapac-enc "input.wav" -o output.m4a
```

A successful encode creates `output.m4a`. The destination must not already exist, and its extension selects the container (`.caf`, `.m4a` or `.mp4`).
Later examples use macOS / Linux syntax. In Windows PowerShell, replace `./mapac-enc` with `.\mapac-enc.exe`.

Input is interleaved Int16, Int24 or Float32 PCM at 44.1 or 48 kHz.

| Input container | Supported layouts |
| --- | --- |
| LPCM CAF | Mono, stereo, 5.1, 7.1, 7.1.4, 9.1.6, 22.2 |
| WAV / RF64 | Mono, stereo, 5.1, 7.1, 7.1.4 |

The encoder detects the container from the file contents. Extensible WAVE also supports left-aligned Int16 and Int24 with zero padding in the low bits. For multichannel files without speaker metadata, supply both the layout and the input order.

```sh
./mapac-enc "untagged.wav" -o out.caf --input-layout 7.1.4 --input-order wave
./mapac-enc "six.wav" -o six.caf --input-layout 5.1 --input-order C,L,R,Ls,Rs,LFE
```

Values that conflict with existing metadata are rejected. For 7.1 and 7.1.4, WAVE places rear surrounds before side surrounds. The encoder automatically reorders them for APAC. See the [full channel orders](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/cli.md#声道声明).

Exit code `0` means success, `1` means an input or write error, and `2` means invalid command-line usage.

## Bitrate and playback options

This example uses a 48 kHz 7.1.4 file with speaker metadata.

```sh
./mapac-enc "mix.wav" -o mix.mp4 --bitrate 2048k --preroll --fast-start
```

- Omit **`--bitrate`** to use high-quality VBR. File size depends on the material.
- **`--bitrate 2048k`** targets 2,048,000 bit/s across all channels, counting audio payload only. The goal for full tracks is ±2%. If the encoder misses it, it keeps the file, warns on stderr and sets `output.bitrate.met_target` to `false`. Very short or nearly silent recordings are more likely to miss the target.
- **`--preroll`** embeds the previous frame every 75 packets, deferring the refresh when the packet would be too large. If a deferred refresh is still pending at the end of the file, `output.preroll.pending` is `true`. The extra data counts toward the bitrate and adds no playback time. Preroll is off by default.
- **`--fast-start`** places the index before the audio in M4A or MP4. Audio packets are written once and stay identical. Reserved space may increase the file size slightly. This option works independently of `--preroll`. CAF rejects it.

At 48 kHz, the measured starting points are `320k` for stereo, `512k` for 5.1 and `1536k` for 7.1.4. These rates passed both file and streaming checks on the recordings tested. They do not guarantee transparency. See [measured recommendations](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/cli.md#实测推荐码率) for other layouts.

## Platform support

For 0.3.0, each platform reproduced 364 synthetic VBR files, 252 container and mode combinations, and 112 fast-start cases. All 728 outputs on each platform matched the macOS ARM64 reference byte for byte.

| Platform | Test environment |
| --- | --- |
| macOS ARM64 | Native M4 Pro, including objective measurements and Apple AudioToolbox comparisons |
| macOS x86_64 | Rosetta |
| Windows x64 | Native MSVC |
| Linux ARM64 | Debian Bookworm container |
| Linux x86_64 | Cross-linked, run in an amd64 Debian Bookworm container |

The Apple comparison requires a version of macOS with APAC decoding support.

## Before you start

- **APAC is lossy.** Peaks and samples change after decoding. Objective measurements cannot establish perceptual transparency or compression efficiency equal to Apple's encoder.
- **Only discrete speaker channels are supported.** The encoder produces no HOA, object scenes, BWE2, LRVQ, DRC or loudness metadata. Render ADM BWF objects to PCM with a defined speaker layout first.
- **Input levels and sample rates are preserved.** The encoder does no resampling, downmixing, normalization or clipping. It rejects NaN, infinities and unrepresentable amplitudes. Floating-point input above full scale may clip on playback.
- **Playback requires an APAC decoder.** Tools without APAC support may report a multichannel track as stereo. Check it with `mapac` or another APAC decoder.
- **Existing files are never overwritten.** The encoder writes to a temporary file in the same directory until the encode completes, and removes it on handled errors.

If you run into a problem, please open an [issue](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/issues) with the program version,
operating system, command and error message. Remove personal paths first, and only share audio you have the right to share.

## Using the Rust libraries

| Crate | Purpose |
| --- | --- |
| `macinencode-apac-core` | Takes interleaved PCM and delivers the APAC configuration and compressed packets |
| `macinencode-apac-io` | Reads PCM, validates layouts and writes CAF, M4A or MP4 |

```rust
use macinencode_apac_io::{encode_file, InputOptions};

fn main() -> std::io::Result<()> {
    let (_, output) = encode_file("mix.wav", "mix.caf", &InputOptions::default())?;
    println!("{} bytes", output.file_bytes);
    Ok(())
}
```

Use `encode_file_with_options` for bitrate and preroll settings, or `encode_file_fast_start` for an M4A or MP4 with a front index. For your own container, pass blocks of interleaved PCM in APAC channel order to `macinencode_apac_core::Encoder`. It emits compressed packets in one pass. Call `finish` to drain the last frames and get the valid frame count.
See the [library guide](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/library.md) for dependency setup, block-based encoding and limitations. Every crate forbids `unsafe`.

## Validation

The [0.3.0 release](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results-v0.3.0.md) achieved a median **1.888× speedup** over 0.2.0 in eight single-threaded, two-pass target bitrate tests on the same machine. In default VBR mode, 380 CAF files and 84 container combinations matched the 0.2.0 release byte for byte.

Version 0.2.0 passed 380 high-quality measurements, 252 container and mode combinations, and readback of an MP4 larger than 4 GiB.
Output was decoded with both mapac's independent decoder and Apple AudioToolbox. The [0.2.0 results](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results-v0.2.0.md)
list bitrate and quality per programme, the candidates that failed, and measured cost.

See the [development guide](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/development.md) for local tests, interoperability tests and packaging.

## Documentation

| Document | Contents |
| --- | --- |
| [Command reference](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/cli.md) | Input requirements, channel orders, recommended bitrates, report fields and exit codes |
| [Library guide](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/library.md) | Rust APIs, encoding process, optional tools and containers |
| [Development guide](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/development.md) | Workspace, tests and local packaging |
| [Qualification method](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/qualification.md) | Objective acceptance rules, measurement scripts and commands |
| [0.3.0 validation results](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results-v0.3.0.md) | Matched bitrate comparisons, listening, speed, fast start and cross-platform results |
| [0.2.0 results](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results-v0.2.0.md) | Complete programmes, bitrate, containers and cross-platform results |
| [0.1.0 results](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/docs/results.md) | The first version, with its original criteria |
| [Third-party data](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/THIRD_PARTY.md) | Sources and licenses of the encoding constants |

## License

The project's code is released under the [MIT License](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/LICENSE). The AAC Huffman tables, band offsets and TNS limits in `sq-codebooks.json` and `aac-sfb-tns-v1.json` come from vo-aacenc under Apache-2.0 (see [THIRD_PARTY.md](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/THIRD_PARTY.md) and [LICENSES/Apache-2.0.txt](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/LICENSES/Apache-2.0.txt)). They are compiled into `macinencode-apac-core`, so that crate declares `MIT AND Apache-2.0`. The other crates use `MIT`.

This project was written independently for interoperability and research. It is not affiliated with, sponsored by or endorsed by Apple Inc. Apple and AudioToolbox are trademarks of Apple Inc. Names such as APAC are used only to describe compatibility.

### Disclaimer

- The repository contains no Apple binaries, decompiled code, SDK files or source media. See [THIRD_PARTY.md](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/THIRD_PARTY.md) for the origin of the encoding constants and how they were measured.
- The psychoacoustic model and bit allocation are this project's own engineering choices and do not describe Apple's encoder. The software is provided "as is", without warranty of any kind, express or implied (see [LICENSE](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/blob/main/LICENSE)).
- APAC and related audio technologies may be covered by third-party patents. This project's license does not grant rights under any third-party patents. Assess the patent and legal requirements in your jurisdiction before using or distributing it in a product.
- Respect the copyright and license terms of any audio you process with this project.
