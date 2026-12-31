# mapac-enc 使用说明

把一个离散声道 PCM 文件编码为 APAC 音频，可输出 CAF、M4A 或 MP4。编码器保持原始采样率和扬声器位置，不混音、不重采样、不自动调整增益。可使用默认高音质 VBR，或指定整段平均码率。

## 快速开始

在终端进入包含 `mapac-enc` 的目录。输入和输出路径可用绝对路径，相对路径从当前工作目录计算。Windows PowerShell 下将示例中的 `./mapac-enc` 换成 `.\mapac-enc.exe`。

```sh
./mapac-enc --version
./mapac-enc "mix.wav" -o "encoded.caf"
./mapac-enc "surround.caf" -o "surround.m4a" --bitrate 2048k
./mapac-enc "mix.wav" -o "mix.mp4" --bitrate 2.048M --preroll --fast-start
```

扩展名选择输出格式，支持 `.caf`、`.m4a` 或 `.mp4`（不区分大小写），父目录须存在，已有文件和符号链接不会被覆盖。程序在同目录创建临时文件，写完包表、回填长度并同步后才提交。遇到可处理的错误会清理临时文件。长节目还需为变长包索引预留少量空间，各索引超过 1 MiB 后分别转到临时文件。

M4A 和 MP4 都是单音轨、非分片的音频文件，使用 `mp42` 品牌。两种扩展名产生相同的文件内容。解码配置 `dapa` 决定实际声道布局。通用工具只读取样本描述中的占位值时，可能把多声道音轨显示成双声道。请用支持 APAC 的解码器复核。默认将索引 `moov` 写在音频数据后面，首尾裁剪由编辑列表表示。

### 快速起播

对 M4A 或 MP4 加 `--fast-start`，播放器可以在读到音频数据之前取得索引。程序按已知帧数预留空间，完成编码后回填索引，多余空间写成 `free` 区块。音频载荷只写一次，文件大小可能略增。填充不计入载荷码率。CAF 不支持该选项，指定时会报错。

`--fast-start` 可以和 `--preroll` 独立使用。前者改变文件中索引的位置，后者在音频包里保存独立起播需要的前一帧。仅切换 `--fast-start` 不改变音频包、采样率、有效时长或解码结果。成功报告的 `output.fast_start` 记录索引是否前置。

## 输入要求

输入为 **44.1 或 48 kHz** 的交错 Int16、Int24 或 Float32 PCM。按文件内容识别格式。拒绝空音频、残缺帧、不支持的编码和非有限浮点数。允许绝对值大于 1 的可表示浮点样本，无法用合法 SQ 增益表示时报告位置并退出。APAC 是有损编码，重建后的峰值可能变化。

| 输入容器 | 布局和采样表示 |
| --- | --- |
| LPCM CAF v1 | 全部七种布局。每包一帧，紧凑大端或小端。带有效 PCM 包表时仅读取有效区间 |
| WAV | Mono 至 7.1.4。支持 RIFF 的 PCM、IEEE Float 和 WAVE_FORMAT_EXTENSIBLE |
| RF64 | 支持与 WAV 相同的 PCM，要求 ds64 提供一致的大小和帧数信息。文件名也可为 .wav |

扩展 WAVE 支持高位对齐的 Int16 和 Int24，额外的低位填充必须为零。普通 32 位整数、Float64、WAVE 中未约定的扬声器掩码以及多段音频数据不在此版本范围内。WAVE 接受的非零掩码为 `0x4`、`0x3`、`0x3f` 或 `0x60f`、`0x63f`、`0x2d63f`。

## 声道声明

一般情况下直接使用文件中的布局。CAF 支持下表的标准标签、可明确匹配的逐声道描述、受支持的声道位图以及部分顺序不同但扬声器相同的标签。WAV 和 RF64 使用声道掩码。无标签的单声道和双声道默认按 Mono 和 Stereo 读取。

CAF 接受的非零声道位图为 `0x4`（单独的中置按 Mono 读取）、`0x3`（Stereo）和 `0x3f`（5.1）。Core Audio 位图没有后环绕 Rls / Rrs 对应的位。`0x60f`、`0x63f` 和 `0x2d63f` 在 CAF 中含有 SurroundDirect 声道，程序会拒绝这些声明。7.1 及以上的 CAF 请使用匹配的布局标签或逐声道描述。

多声道文件缺少扬声器声明时，必须同时提供 `--input-layout` 和 `--input-order`。即使手动指定了参数，也会与已有声明核对。已有标签冲突、通道数不符、标签缺失或重复的自定义顺序都会被拒绝。

```sh
./mapac-enc "untagged.wav" -o "out.caf" --input-layout 7.1.4 --input-order wave
./mapac-enc "untagged.caf" -o "wide.caf" --input-layout 9.1.6 --input-order apac
./mapac-enc "six.wav" -o "six.caf" --input-layout 5.1 --input-order C,L,R,Ls,Rs,LFE
```

`wave` 表示标准 WAVE 顺序。7.1 与 7.1.4 中后环绕先于侧环绕。`apac` 表示下表的顺序。也可以逗号分隔，按文件中各路实际排列逐个写出下表的扬声器名称。自定义顺序只改变读取位置，不做空间渲染。

| 布局 | 通道数 | APAC 与核心库的输入顺序 |
| --- | ---: | --- |
| mono | 1 | Mono |
| stereo | 2 | L R |
| 5.1 | 6 | L R C LFE Ls Rs |
| 7.1 | 8 | L R C LFE Ls Rs Rls Rrs |
| 7.1.4 | 12 | L R C LFE Ls Rs Rls Rrs Vhl Vhr Ltr Rtr |
| 9.1.6 | 16 | L R C LFE Ls Rs Rls Rrs Lw Rw Vhl Vhr Ltm Rtm Ltr Rtr |
| 22.2 | 24 | Lw Rw C LFE2 Rls Rrs L R Cs LFE3 Lss Rss Vhl Vhr Vhc Ts Ltr Rtr Ltm Rtm Ctr Cb Lb Rb |

16 通道也可能是三阶 HOA。此版本不解析 HOA、对象场景或压缩输入。含对象的 ADM BWF 须先通过其他流程形成有明确扬声器布局的离散 PCM 母带。

## 目标平均码率

不指定 `--bitrate` 时使用单遍高音质 VBR。指定后，文件第一遍分析有效 PCM 的活动程度和频谱复杂度，第二遍编码并根据实际包长调整。两次读到的格式、布局和 PCM 必须一致。无需缓存整曲音频。

`--bitrate 2048000`、`--bitrate 2048k` 和 `--bitrate 2.048M` 都指定 **全部声道合计** 2,048,000 bit/s。换算结果须在 1 到 4,294,967,295 整数 bit/s 之间。不带单位时写正整数。十进制单位 k 和 M 大小写均可，分别允许最多三位和六位小数。可以自由指定未验证的码率。码率优先时允许调整量化精度，瞬时码率可浮动。

`output.bitrate` 给出模式 `quality_vbr` 或 `target_average`、遍数 `passes`、目标 `target_bps`、实测 `actual_bps`、有符号偏差 `deviation_percent` 及 `met_target`。未指定目标时，目标、偏差和达标状态为 null。按实际总包字节与有效帧数的整数比例判断，偏差恰好 ±2% 也达标。

编码成功但超差时，程序保留文件，正常返回 0 并在 stderr 警告。`complete=true` 表示文件已完成，码率验收仍为 `met_target=false`。`reason` 区分全静音 `silent_input`、不足两包有效时长 `short_input`、超出预算 `budget_exceeded` 或未用足预算 `budget_unused`。实际可达范围取决于节目与布局。不会为凑码率写无用填充。

### 实测推荐码率

表中给出 0.3.0 通过独立完整节目测试的起点，单位为所有声道合计的十进制 kbps。每个建议值都同时通过文件两遍、流式单遍及预卷开关组合的码率、解码和客观音质检查。

| 采样率 | 布局 | 建议参数 | 独立节目数 |
| --- | --- | --- | ---: |
| 44.1 kHz | Stereo | `--bitrate 512k` | 1 |
| 48 kHz | Mono | `--bitrate 256k` | 1 |
| 48 kHz | Stereo | `--bitrate 320k` | 1 |
| 48 kHz | 5.1 | `--bitrate 512k` | 1 |
| 48 kHz | 7.1 | `--bitrate 1408k` | 1 |
| 48 kHz | 7.1.4 | `--bitrate 1536k` | 2 |
| 48 kHz | 9.1.6 | `--bitrate 2816k` | 2 |
| 48 kHz | 22.2 | `--bitrate 4096k` | 1 |

开启预卷不需要另加码率。本次补测了 5.1 和 7.1.4 的较低档位，因此下调了这两种布局的建议起点。用同一批录音复测 0.2.0 时，这两档也通过了客观检查。

同一段 7.1.4 录音分别以 1024 和 1536 kbps 编码。两档盲听中，听者均未分辨出 0.3.0 和 0.2.0 的差别，但都觉得大提琴在参考音频里与其他声部融合得略好。需要保留细腻声部平衡时，建议用实际节目和监听设备复核，或省略 `--bitrate` 使用默认高音质 VBR。

表内数值是选定节目和测试点的结果，无法覆盖所有录音。44.1 kHz 的其余布局已做合成信号和封装验证，尚缺独立完整节目，不列推荐值。

估算音频载荷时，用目标 bit/s 乘以有效秒数再除以 8。容器开销另计，单包大小也会浮动。若优先考虑音质且没有体积目标，直接省略 `--bitrate`。

## 可选预卷

`--preroll` 从零基第 75 个包开始，在刷新点内嵌前一包，支持带解码配置的独立起播。默认关闭。75 包在 48 kHz 下为 1.6 秒，在 44.1 kHz 下约为 1.74 秒。前包超过声道数 × 2,048 字节，或合并后整包超过声道数 × 4,096 字节时自动顺延，保留原有量化精度。例如第 75 包顺延至 78 包，下一次计划在 153 包。普通播放器是否利用这些刷新点取决于其读包方式。

`output.preroll` 报告实际刷新次数、首末位置、最短、最长和最后一个间隔，间隔从第 0 包或上一个实际刷新点起算。`delayed_refreshes` 是顺延后已成功写入的次数，`skipped_packets` 是超限跳过的位置总数，其中 `oversized_outer` 仅统计合并后超限的位置。`pending` 表示到文件末尾尚未完成的顺延。`embedded_bytes` 仅统计内嵌包，实际载荷码率还计入头部和对齐。

## 结果与退出码

成功返回 0，标准输出为一个 JSON 对象。输入或写入错误返回 1，诊断写到标准错误。命令行用法错误返回 2。`--help` 和 `--version` 输出文本。

- `input.labels` 和 `output.labels` 分别记录输入和 APAC 中的扬声器顺序。`output.source_channel_indices` 按输出通道列出从零开始的源通道索引。
- `input.peak` 是输入绝对峰值。`input.layout_source` 区分文件声明、单声道或双声道约定、手动指定。
- `output.valid_frames` 为每声道有效音频帧数。加上 `priming_frames` 和 `remainder_frames` 等于 `packets × 1024`。CAF 包表或 MP4 编辑列表已声明首尾裁剪，播放时只裁一次。
- `output.average_payload_bps` 是所有声道的总载荷比特数除以有效秒数。`payload_bytes` 不含封装开销，`file_bytes` 包含完整文件，`max_packet_bytes` 是最大包长。
- `output.window_counts` 统计所有声道分析时选定的四种窗型（包括省略的静音元素）。每组八个短窗计一次，四项之和等于包数乘以声道数。

连续静音时，编码器可以省略整个元素的频谱。`output.tools.omitted_elements` 是省略的元素总数，`omitted_channel_windows` 是这些元素对应的声道窗数。一对声道计一个元素、两个声道窗。只有整个分析窗内所有成员的样本都精确为零，才会省略。解码器仍会输出上一窗的重叠尾部。

`output.tools.shared_pairs` 统计共用窗信息的声道对次数，`cac_pairs` 只统计含非零 CAC 增益的声道对次数，`cac_bands` 累加所有窗组中非零增益的频带数。`tns_channels` 和 `tns_windows` 是启用 TNS 的声道次数和实际滤波的窗口数。`joint_pairs` 统计同时启用非零 CAC 和 TNS 的声道对次数。

若重定向报告，可用 `./mapac-enc input.wav -o encoded.caf > report.json`，确保重定向路径与音频路径不同。若在写入终端报告前输出文件已经提交，后续管道错误不会删除成品。

## 项目与许可

源码、问题反馈和其他文档见 [MacinEncode-APAC-Core](https://github.com/SakuzyPeng/MacinEncode-APAC-Core)。项目代码采用 MIT 许可，部分编码常量适用 Apache-2.0，详见 `LICENSE`、`THIRD_PARTY.md` 和 `LICENSES` 目录。

本项目独立编写，与 Apple Inc. 不存在隶属、赞助或认可关系。APAC 及相关技术可能受第三方专利保护，本项目的许可证不授予任何第三方专利的许可。在产品中使用或分发之前，请自行评估专利与法律要求。
