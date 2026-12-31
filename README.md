# MacinEncode APAC Core

**简体中文** · [English](README.en.md)

`mapac-enc` 将 **WAV、RF64 或 LPCM CAF** 中的 PCM 编码为 **Apple Positional Audio Codec（APAC）离散声道音频**，写入 **CAF、M4A 或 MP4**，并在标准输出返回 JSON 报告。编码器用 Rust 独立实现，可在 Windows、Linux 和 macOS 运行，无需 Apple SDK。也可以直接接入 Rust 库。

默认以高音质 VBR 单遍编码，也可以指定整段平均码率。编码器逐声道检测瞬态，切换长窗、过渡窗和八短窗，自适应选择共享 ICS、CAC 和 TNS，并省略精确静音的元素。解码和码流检查由配套项目
[MacinDecode APAC Core](https://github.com/SakuzyPeng/MacinDecode-APAC-Core) 提供。

**0.3.0 已完成六组人工盲听。** 听者未分辨出 0.2.0 和 0.3.0 的差异。在两组 7.1.4 对照中，听者认为参考音频中的大提琴与其他声部融合得略好。[验收记录](docs/results-v0.3.0.md) · [命令行说明](docs/cli.md) · [Rust 库接口](docs/library.md)

## 目录

- [能用它做什么](#能用它做什么)
- [获取 CLI](#获取-cli)
- [第一次编码](#第一次编码)
- [码率与起播选项](#码率与起播选项)
- [平台支持](#平台支持)
- [使用前了解](#使用前了解)
- [作为 Rust 库使用](#作为-rust-库使用)
- [验证情况](#验证情况)
- [文档](#文档)
- [许可证](#许可证)

## 能用它做什么

- **保留采样率和扬声器位置**，支持单声道、立体声、5.1、7.1、7.1.4、9.1.6 和 22.2。
- 用 **`--bitrate` 控制平均码率**，按所有声道合计。文件输入会自动执行两遍编码。
- 用 **`--preroll` 支持中途独立起播**，用 **`--fast-start` 前置索引**，让播放器先读到 M4A 或 MP4 的索引。
- **分块处理长节目**，无需缓存整曲音频。RF64 输入和 MP4 输出均可超过 4 GiB。
- 通过 **JSON 报告核对结果**，包括声道映射、输入峰值、有效帧数、首尾裁剪、实际码率和文件大小。
- 将 **Rust 库接入自己的程序**，由核心库逐包交付压缩数据，或由文件库读取 PCM 和写入容器。

## 获取 CLI

从源码构建需要 **Rust 1.98.0**。rustup 会按 `rust-toolchain.toml` 自动选择该版本。

```sh
git clone https://github.com/SakuzyPeng/MacinEncode-APAC-Core.git
cd MacinEncode-APAC-Core
cargo build --release --locked -p mapac-enc
```

默认生成 `target/release/mapac-enc`，Windows 下文件名为 `mapac-enc.exe`。若配置了 `CARGO_TARGET_DIR`，请在该目录下的 `release` 中查找。

## 第一次编码

在终端中进入程序所在目录，把下面的 `input.wav` 换成你的 PCM 文件路径。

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

成功后得到 `output.m4a`。目标文件必须尚不存在，扩展名决定输出容器（`.caf`、`.m4a` 或 `.mp4`）。
后续示例使用 macOS / Linux 写法，Windows PowerShell 将 `./mapac-enc` 换为 `.\mapac-enc.exe`。

输入为 44.1 或 48 kHz 的交错 Int16、Int24 或 Float32 PCM。

| 输入容器 | 支持的布局 |
| --- | --- |
| LPCM CAF | Mono、Stereo、5.1、7.1、7.1.4、9.1.6、22.2 |
| WAV / RF64 | Mono、Stereo、5.1、7.1、7.1.4 |

格式按文件内容识别。扩展 WAVE 也接受高位对齐的 Int16 和 Int24，低位填充须为零。多声道文件缺少布局声明时，需要同时说明布局和输入顺序。

```sh
./mapac-enc "untagged.wav" -o out.caf --input-layout 7.1.4 --input-order wave
./mapac-enc "six.wav" -o six.caf --input-layout 5.1 --input-order C,L,R,Ls,Rs,LFE
```

手动指定的内容与文件已有标签冲突时会报错。WAVE 的 7.1 / 7.1.4 后环绕先于侧环绕，编码前会自动切换到 APAC 顺序。
各布局的完整顺序见[声道声明](docs/cli.md#声道声明)。

退出码 `0` 表示成功，`1` 表示输入或写入错误，`2` 表示命令行用法错误。

## 码率与起播选项

以下示例使用已标注扬声器布局的 48 kHz 7.1.4 文件。

```sh
./mapac-enc "mix.wav" -o mix.mp4 --bitrate 2048k --preroll --fast-start
```

- 省略 **`--bitrate`** 时使用高音质 VBR，节目内容决定文件大小。
- **`--bitrate 2048k`** 将所有声道的合计平均码率设为 2,048,000 bit/s，只计音频载荷。完整节目以 ±2% 为目标。超差时保留成品，在标准错误输出警告，并将 `output.bitrate.met_target` 设为 `false`。极短或接近静音的输入尤其可能偏离目标。
- **`--preroll`** 默认关闭。启用后每 75 包刷新一次，前包过大时自动顺延。若到文件末尾仍未刷新，报告中 `output.preroll.pending` 为 `true`。嵌入数据计入码率，不增加播放时长。
- **`--fast-start`** 将 M4A 或 MP4 的索引前置。音频只写一次，包内容不变，预留空间可能让文件略微增大。可与 `--preroll` 独立使用。CAF 不接受此选项。

48 kHz 的实测起点为立体声 `320k`、5.1 `512k`、7.1.4 `1536k`。这些档位同时通过了所测完整节目的文件和流式检查，不能保证听感透明。其余布局见[实测推荐码率](docs/cli.md#实测推荐码率)。

## 平台支持

0.3.0 在以下五个平台分别重放了 364 份合成 VBR、252 份封装与模式组合、112 份快速起播用例。每个平台的 728 份输出均与 macOS ARM64 逐字节一致。

| 平台 | 验证环境 |
| --- | --- |
| macOS ARM64 | M4 Pro 原生，另做客观测量和 Apple AudioToolbox 对照 |
| macOS x86_64 | Rosetta |
| Windows x64 | 原生 MSVC |
| Linux ARM64 | Debian Bookworm 容器 |
| Linux x86_64 | 交叉链接，在 amd64 Debian Bookworm 容器中运行 |

Apple 对照需要具备 APAC 解码能力的 macOS。

## 使用前了解

- **APAC 是有损编码**。重建后的峰值和样本值会变化。客观指标不能证明听感透明，也不代表达到 Apple 编码器的压缩效率。
- **只编码离散声道**，不生成 HOA、对象场景、BWE2、LRVQ、DRC 或响度元数据。含对象的 ADM BWF 须先渲染成有明确扬声器布局的 PCM。
- **编码前不重采样、下混、归一化或削波**。NaN、无穷值和不可表示的幅值会被拒绝。超出满量程的浮点信号可能在播放设备上削波。
- **播放需要支持 APAC 的解码器**。不识别 APAC 的工具可能把多声道音轨显示成双声道，请用 `mapac` 或其他 APAC 解码器复核。
- **输出文件必须尚不存在**。程序先写入同目录临时文件，遇到可处理的错误时清理，成功后才提交成品。

遇到问题时，欢迎在 [Issues](https://github.com/SakuzyPeng/MacinEncode-APAC-Core/issues) 中提供程序版本、
操作系统、使用的命令和错误提示。提交前请去掉命令里的个人路径。分享音频时请确认拥有相应权限。

## 作为 Rust 库使用

| crate | 用途 |
| --- | --- |
| `macinencode-apac-core` | 接收交错 PCM，逐包交付 APAC 配置和压缩数据 |
| `macinencode-apac-io` | 读取 PCM、校验布局，写入 CAF、M4A 或 MP4 |

```rust
use macinencode_apac_io::{encode_file, InputOptions};

fn main() -> std::io::Result<()> {
    let (_, output) = encode_file("mix.wav", "mix.caf", &InputOptions::default())?;
    println!("{} bytes", output.file_bytes);
    Ok(())
}
```

设置目标码率或预卷时使用 `encode_file_with_options`。M4A 或 MP4 需要前置索引时使用 `encode_file_fast_start`。自行封装时，`macinencode_apac_core::Encoder` 按 APAC 声道顺序接收分块 PCM，单遍输出压缩包。必须调用 `finish` 排空尾帧并取得有效帧数。
依赖写法、分块编码和完整限制见[库接口](docs/library.md)。所有 crate 禁用 `unsafe`。

## 验证情况

[0.3.0](docs/results-v0.3.0.md)在同机八组单线程目标码率文件测试中，两遍编码提速中位数为 **1.888×**。默认 VBR 的 380 个 CAF 和 84 个封装组合与 0.2.0 正式版逐字节相同。客观结果仅供参考。

0.2.0 通过 380 项高音质测量、252 项封装和模式组合，以及实际超过 4 GiB 的 MP4 读回。编码结果分别由 mapac 的独立解码器和 Apple AudioToolbox 解码核对。
逐节目的码率与音质、未通过的候选点和实测开销见 [0.2.0 验收记录](docs/results-v0.2.0.md)。

本地测试、互操作测试和打包步骤见[开发说明](docs/development.md)。

## 文档

| 文档 | 说明 |
| --- | --- |
| [命令行说明](docs/cli.md) | 输入要求、声道顺序、推荐码率、报告字段和退出码 |
| [库接口](docs/library.md) | Rust 接口、编码流程、可选工具和封装 |
| [开发说明](docs/development.md) | 工作区、测试和本地打包 |
| [复测方法](docs/qualification.md) | 客观验收规则、测量脚本和复现命令 |
| [0.3.0 验收记录](docs/results-v0.3.0.md) | 同码率比较、盲听、速度、快速起播和跨平台结果 |
| [0.2.0 验收记录](docs/results-v0.2.0.md) | 完整节目、码率、封装和跨平台结果 |
| [0.1.0 历史记录](docs/results.md) | 首个版本的原始口径 |
| [第三方数据](THIRD_PARTY.md) | 编码常量的来源与许可 |

## 许可证

项目代码以 [MIT](LICENSE) 发布。`sq-codebooks.json` 与 `aac-sfb-tns-v1.json` 中的 AAC Huffman 码表、频带边界和 TNS 限制取自 vo-aacenc，适用 Apache-2.0（见 [THIRD_PARTY.md](THIRD_PARTY.md) 和 [LICENSES/Apache-2.0.txt](LICENSES/Apache-2.0.txt)）。它们在构建时编入 `macinencode-apac-core`，因此该 crate 声明 `MIT AND Apache-2.0`，其他 crate 为 `MIT`。

本项目为互操作和研究目的独立编写，与 Apple Inc. 不存在隶属、赞助或认可关系。Apple 和 AudioToolbox 是 Apple Inc. 的商标。提及 APAC 等名称仅用于说明兼容对象。

### 免责声明

- 仓库不包含苹果二进制、反编译代码、SDK 文件或源媒体。编码常量的来源和测量方式见 [THIRD_PARTY.md](THIRD_PARTY.md)。
- 心理声学模型和码率分配是本项目的工程选择，不代表 Apple 编码器的行为。软件按“原样”提供，不附带任何明示或默示担保（见 [LICENSE](LICENSE)）。
- APAC 及相关音频技术可能受第三方专利保护。本项目的许可证不授予任何第三方专利的许可。在产品中使用或分发之前，请自行评估所在法域的专利与法律要求。
- 使用本项目处理音频时，请遵守相应内容的版权与许可条款。
