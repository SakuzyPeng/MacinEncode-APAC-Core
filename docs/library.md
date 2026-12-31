# Rust 接口和编码边界

工作区使用 Rust 1.98.0、edition 2024。三个 crate 都禁用 unsafe。编码过程不依赖 macOS 或 MacinDecode。Apple AudioToolbox 和独立的 mapac 只出现在可选的互操作测试中。

| crate | 适用范围 |
| --- | --- |
| `macinencode-apac-core` | 接收交错 PCM，逐包交付配置和压缩数据，不负责文件路径 |
| `macinencode-apac-io` | 读 PCM、校验布局、转换顺序、写 CAF、M4A 或 MP4，防止覆盖文件 |
| `mapac-enc` | 命令行参数、退出码和 JSON 报告 |

各 crate 尚未发布到 crates.io。在调用方的 Cargo.toml 中添加 Git 依赖，只需要编码包时可以只依赖核心 crate。建议加上 `rev` 固定到具体提交。

```toml
[dependencies]
macinencode-apac-core = { git = "https://github.com/SakuzyPeng/MacinEncode-APAC-Core" }
macinencode-apac-io = { git = "https://github.com/SakuzyPeng/MacinEncode-APAC-Core" }
```

已有本地检出时，也可以将 `git` 换成指向 `crates/` 下对应目录的 `path`。

## 从文件到文件

```rust,no_run
use macinencode_apac_io::{encode_file, InputOptions};

fn main() -> std::io::Result<()> {
    let (src, dst) = encode_file("mix.wav", "mix.caf", &InputOptions::default())?;
    assert_eq!(src.frames, dst.stream.valid_frames);
    println!("{} bytes", dst.file_bytes);
    Ok(())
}
```

对于缺少多声道布局的文件，可用 `InputOptions` 同时指定 `layout` 和 `order`。例如，`layout: Some(Layout::Surround714)` 与 `order: Some(InputOrder::Wave)` 表示 7.1.4 的 WAVE 排列。详见[输入顺序和支持边界](cli.md)。

## 接收交错 PCM 并写入 CAF

```rust
use macinencode_apac_io::{CafFile, Config, Layout};

fn encode(blocks: impl Iterator<Item = Vec<f32>>) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::new(48_000, Layout::Surround714)?;
    let mut file = CafFile::create("result.caf", cfg)?;
    for block in blocks {
        file.push(&block)?;
    }
    let completed = file.finish()?;
    println!("{} frames", completed.stream.valid_frames);
    Ok(())
}
```

`CafFile` 管理临时文件和最终路径。若调用方自己管理文件或内存流，使用 `CafEncoder::new(writer, config)`。其 `Write + Seek` 目标必须为空且位于起点。成功的 `finish` 返回写入器和 `StreamInfo`。失败时调用方需丢弃尚未完成的输出。可运行的示例见 [stereo.rs](../crates/macinencode-apac-io/examples/stereo.rs)。

## 获取 APAC 包

```rust
use macinencode_apac_core::{Config, Encoder, Error, Layout, StreamInfo};

fn encode_packets<'a>(
    blocks: impl Iterator<Item = &'a [f32]>,
    mut write_packet: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<(Vec<u8>, StreamInfo), Error> {
    let cfg = Config::new(44_100, Layout::Stereo)?;
    let cookie = cfg.cookie();
    let mut encoder = Encoder::new(cfg);
    for block in blocks {
        encoder.push(block, &mut write_packet)?;
    }
    let info = encoder.finish(write_packet)?;
    Ok((cookie, info))
}
```

- `Config::cookie()` 包含带长度和类型的完整 `dapa` 配置。调用方在首包前即可取得。回调每次收到一个完整 APAC 包，若要在回调返回后使用，须复制内容并保留每包的长度。
- `push` 接收任意数量的完整 PCM 帧，顺序为 `Layout::labels()`。一次调用可能交付零个或多个包。每次输入的样本总数必须是声道数的整数倍。非有限样本、不可表示的幅值、分块错误或回调失败都会终止该流。丢弃未完成的数据，创建新的编码器再开始。
- 单遍处理保留一帧重叠和一帧前视。输入累计达到 2,048 个音频帧后可交付首包，更短的节目在 `finish` 时交付。该接口允许离线分块，未对实时调度、无内存分配或录音延迟做保证。
- 必须调用 `finish`，即使输入帧数恰好是 1,024 的倍数。它会补齐最后一段、排空重叠，并返回有效帧数、起始延迟和尾部填充。前视影响交付时机，不能重复计到播放延迟。空节目返回错误。

## 频谱与量化

每个声道保留独立的过渡窗、重叠、起音检测和噪声估计状态。以 128 个样本为单位比较短时能量与一阶差分能量，使用一次过渡窗进入或退出八短窗。短窗按八个独立组编码。二进制常量来自[来源记录](../THIRD_PARTY.md)，前向 MDCT 采用 Float64 并用独立的直接 IMDCT 测试重叠重建。

心理声学模型使用频带能量、谱线集中程度、相邻频带的非对称掩蔽和噪声增长限制。当完整时间块的功率比前一块低超过 10 dB 时，逐步收紧覆盖弱信号的两包量化噪声上限，降幅达到 20 dB 后按功率比保护。末尾不足一块时直接按有效样本功率比保护，计算时排除补零。每包最多收紧 30 dB，PCM 增益保持不变。模型属于本编码器的工程选择，不能从中推断 Apple 编码器的内部决策。

量化器在解码端的重建电平中比较相邻候选，检查增益、差分和最大幅值。确定量化频谱后，对每组的 0 至 11 号码本做动态规划，计入分段、比例因子、符号和逃逸位。这里的最少位数指给定量化结果下的分段选择。比例因子搜索有界，无法保证跨全部编码工具的全局最优。

## 可选编码工具

默认省略精确静音的元素，并为布局中的成对声道尝试共享窗信息（ICS）和 CAC。左右窗型不同时沿用独立编码。窗型一致时，按频带估计相关性并在可用的增益索引中选择旋转方向。编码器试算共同的最高频带、两路量化、分段和增益游程的总位数，在逆混合后复核原始声道误差。误差预算不满足时会收紧相应频带再试一次。没有节省或误差仍过大则回退。两种候选共用同一份分析，检测器和掩蔽状态只推进一次。

时域噪声整形（TNS）在原始声道上进行。按频带归一化频谱后估计反射系数，使用量化后的系数做前向预测。长窗最多 12 阶，短窗逐窗最多 7 阶。LFE 不携带 TNS。能量集中在少数谱线的窗口会跳过预测，避免强音调的舍入误差沿滤波器传播。联合试算时先做 TNS 再做 CAC，重建时按相反顺序。比较完整负载（包括滤波参数），检查滤波后的分带及整段频谱误差。无收益时回退。

要复现旧的逐声道 SQ 路径，使用 `config.with_tools(CodingTools::INDEPENDENT)`。也可以读取 `config.tools()`、调整独立选项后调用 `with_tools`。这些选项不改动 `dapa`。结束时读取 `StreamInfo::tools`，统计只包含外层包中的主帧。

### 内嵌预卷

对分块输入使用 `config.with_preroll(true)`。文件转换可调用 `encode_file_with_options(input, output, &input_options, EncoderOptions { preroll: true, ..Default::default() })`。两者默认关闭预卷。`StreamInfo::preroll` 报告刷新次数、内嵌字节数和实际间隔。`pending` 表示到流末仍有因前帧过大而顺延的刷新点。前帧与完整刷新包分别按声道数乘 2,048 和 4,096 字节检查，任一超限都顺延。每次实际刷新后重新计数。预卷副本与实际前一包相同，不产生额外有效帧。

## 选择输出封装

`encode_file` 和 `encode_file_with_options` 按目标扩展名选取 `OutputFormat`。`OutputFile::create` 提供同样的格式选择和原子提交，用于无法回读的单遍分块输入。`CafFile::create` 始终写 CAF。调用方提供空的 `Write + Seek` 目标时，可以使用 `CafEncoder::new` 或 `Mp4Encoder::new`。两种封装都要原位回填长度，打开文件时请关闭追加模式。自管写入器在失败后必须丢弃未完成的内容。

M4A 与 MP4 使用相同的 `mp42` 单音轨封装。每个外层包占 1,024 帧。`mdhd` 使用完整媒体帧数，电影、音轨及单条编辑的时长为有效帧数，时间基均为采样率。`stss` 和 `prol` 分组按实际刷新位置写入。音频数据顺序写入，默认在末尾生成索引。`mdat` 可用扩展长度，块起点超出 32 位时用 `co64`，长时间线用版本 1。包数超过 32 位时明确报错。

只生成单一离散声道配置的 SQ 码流。没有声道下混、低频增益或响度归一化。不生成 HOA、LRVQ、BWE2、DRC 或场景元数据。量化后的音频可能在局部高于原始峰值。

### 将索引写在音频之前

普通文件用 `encode_file_fast_start`，参数和返回类型与 `encode_file_with_options` 相同，输出扩展名限于 `.m4a` 和 `.mp4`。封装层从输入读取有效帧数。指定目标码率时，仍执行文件两遍编码。

```rust,no_run
use macinencode_apac_io::{encode_file_fast_start, EncoderOptions, InputOptions};

fn main() -> std::io::Result<()> {
    let (_, file) = encode_file_fast_start(
        "mix.wav", "track.m4a", &InputOptions::default(), EncoderOptions::default()
    )?;
    println!("{} bytes", file.file_bytes);
    Ok(())
}
```

分块输入已知精确时长时，使用 `OutputFile::create_fast_start(path, config, frames)`。最后一个参数是每声道的有效 PCM 帧数，不包含前置或排空样本。该接口仍为单遍。实际帧数不符时 `finish` 报错并丢弃临时文件。未知时长时继续使用 `OutputFile::create` 或 `Mp4Encoder::new`。

前置索引按最宽的块偏移和最大刷新次数预留空间。音频写完后在同一个文件回填 `moov`，未用空间和短 `mdat` 头的余量合并为一个 `free`。若最后一个音频块的起点大于 `u32::MAX`，整个偏移表改用 `co64`。

## 文件预分析

`encode_file_with_options` 接收独立的输入解释选项和编码选项。`EncoderOptions::bitrate` 为 `Some` 时自动执行两遍，第一遍按固定帧边界归集统计量，第二遍按剩余预算编码。`StreamInfo::passes` 为 2。文件输入在两遍之间改变布局或样本，结束时会报错并清理临时输出。

第一遍按所选编码工具计算静音包大小。开启预卷时，还会汇总计划刷新点及前包的活动权重，把预计的内嵌开销分摊到整段节目，给末尾的刷新包留出预算。预计平均包长超过预卷容量时，改用实际包长反馈。第二遍先选择主帧，再检查预卷能否写入。实际写出的包长决定后续预算，顺延时不会为了容纳副本而降低当前主帧的精度。

```rust,no_run
use macinencode_apac_io::{encode_file_with_options, EncoderOptions, InputOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let encoding = EncoderOptions {
        bitrate: Some("2048k".parse()?),
        preroll: true,
        ..Default::default()
    };
    let (_, file) = encode_file_with_options("mix.wav", "track.caf",
        &InputOptions::default(), encoding)?;
    if let Some(reason) = file.stream.bitrate_miss_reason() {
        eprintln!("Bitrate warning: {reason}");
    }
    Ok(())
}
```

在核心库中可以用 `RateAnalysis::new(config, target)` 分块 `push` 完整节目，再调用 `finish` 得到正式编码的 `Encoder`。二次输入必须为相同的交错 PCM，分块大小可以改变。结束时校验时长和 Float32 小端样本摘要。已经通过回调交付的包在最终验证前属于未完成结果。

## 单遍目标平均码率

`TargetBitrate` 表示所有声道合计的目标 bit/s，可用 `TargetBitrate::new(320_000)` 或 `"320k".parse::<TargetBitrate>()` 创建。传给 `config.with_bitrate(target)` 后，分块接口在原有的前视范围内根据活动声道、功率、差分能量和已用比特调整各包预算。试算时包含完整的编码工具、比例因子和对齐开销。预卷占用的字节也从总预算扣除。块边界不影响评分或结果。

指定目标码率时，每次搜索复用同一帧的 TNS 分析、原始及滤波频谱的旋转候选和量化误差。根据每个物理窗内的噪声预算调整频带权重，限制高频额外噪声，保留最强频带。孤立脉冲维持全频带保护。每个入选包都经过完整编码和精确计费。默认高音质 VBR 继续使用原有决策。

文件和分块模式都按每个声道的 1,024 帧统计峰值与平均功率。孤立起音可能只有几个样本，平均功率偏低，量化却需要覆盖较宽的频带。峰均功率比超过 128（约 21 dB）时逐渐增加该段的分配权重，最多增至两倍。计算这个比例时，分母对应的 RMS 下限为 −80 dBFS。总码率预算保持不变，默认高音质 VBR 不使用这项加权。

完整节目偏差目标为 ±2%，按有效时长和所有包的载荷字节数计算。调用 `finish` 后，`StreamInfo::bitrate` 给出目标、实值、有符号偏差百分数及 `met_target`。默认高音质 VBR 返回 `None`。合法但不切实际的目标可能无法达标。静音不填充，低码率下为活跃声道保留主频带。流末若出现很长的静音，之前已发出的包不能重写。

示例通过分块读取文件模拟未知时长的来源。它不向编码器传递文件总长度或预分析结果。

```sh
cargo run --release --locked -p macinencode-apac-io --example stream -- input.wav out.caf 320k --preroll
```
