# 离散声道 APAC 客观验收

数值规则保存在 [tools/thresholds.json](../tools/thresholds.json)，标识为 `discrete-sq-v1`。它们是本项目高音质 VBR 的工程验收条件。听感复核可辅助查找失真，这些数字本身不能证明听觉透明，也不表示与 Apple 编码器达到相同的压缩效率。

## 冻结与分组

1. 开发集和独立验收集按录音来源分组。一份录音的不同片段、混音版本和重复转码归在同一组。工具会检查 `recording` 和路径，改名、重新封装或另行导出的同源文件由素材清单维护者识别。
2. 两组各有 112 条合成输入，分别覆盖七种布局、两档采样率、八类信号。频率、扫频范围、脉冲位置、片段长度或随机种子随组别改变。静音的时长也有区别。
3. 真实节目优先使用可用的 PCM 或无损存储。编解码对照以实际输入的 Float32 样本为准。APAC 来源先由 mapac 解码，单独计算再编码新增的损失。无损文件的格式只能说明这一步的存储方式，不能证明此前没有过有损编码。
4. 在开发集上选择指标、限值和测量窗口，提交规则后再运行独立验收。保留失败样本与原因。如需据此调整编码器，该样本转入回归集，另选独立来源。禁止根据独立验收结果放宽原门槛。

## 解码兼容性

每条测试经发布优化构建的 CLI 编成 CAF。分别调用 `mapac decode-sq`（默认冻结精度）和 `mapac decode`（macOS AudioToolbox）。要求元数据、布局标签和帧数符合预期，PCM 摘要与实际内容相符，裁剪后音频不得包含 NaN 或无穷值。向解码器请求的上限比输入多 1,024 帧，以便发现遗留的尾部填充。实际交付的有效帧数必须恰好等于输入帧数。

比较时不做时间搜索、增益匹配或重采样。两路逐样本绝对差不超过 `1e-6 + 1e-5 × abs(Apple 样本)`。这项容差只比较同一编码结果的两套解码输出。原音损失另由下面的独立测试计算。

## 逐声道音质

以原始输入 x 和某一路解码 y 计算 `10 log10(Σx² / Σ(x-y)²)`，单位为 dB。逐声道、逐解码器判定。零误差视为通过，整路原音静音时要求输出全零。两种情况的 SNR 均用空值表示。

| 输入 | 最低 SNR | 目标 |
| --- | ---: | --- |
| 持续音、峰值 1.25 的超幅音 | 64 dB | 相对均方根误差约 0.063% 以内，检查音调和电平 |
| 扫频 | 50 dB | 检查跨频带分配，约 0.32% 以内 |
| 逐声道孤立脉冲 | 52 dB | 约 0.25% 以内，另查峰值位置及前回声 |
| 独立噪声、密集瞬态 | 45 dB | 约 0.56% 以内，覆盖最宽的频谱和快速起音 |
| 峰值 0.00008 的弱音 | 40 dB | 相对误差不超过 1% |
| 真实节目 | 45 dB | 同时考察短时误差和频带能量。极弱声道也可按绝对误差验收 |

真实节目中，当残差的均方根不超过 0.000001（−120 dBFS）时可通过整路 SNR 项。这条替代条件只在参考信号非常弱时才会改变判定。所有输入的最大绝对误差上限为 0.015。超幅音的绝对峰值偏差上限另设为 0.005。

- **短时误差。** 每 1,024 帧一段，包含不足一段的尾部。参考均方根达到 0.001 且达到本声道最大分段均方根的 5% 时，分段 SNR 至少 35 dB。保留最差位置。
- **频带能量。** 2,048 点 Hann 窗，50% 重叠，频带下界为 0、125、500、2,000、4,000、8,000、12,500、18,000 Hz，上界至奈奎斯特频率。整路参考均方根达到 0.0001 时，占参考能量至少万分之一的每个频带偏差不超过 0.5 dB。
- **孤立脉冲。** 峰值帧必须准确。起音前 1,024 个静音样本的残差峰值至多 −62 dBFS，其中距离起音超过 256 帧的部分至多 −105 dBFS。短窗的支撑区间决定了这两段应分别检查。
- **负对照。** 每次运行故意制造换声道、一帧延迟、增益偏差、前回声、静音泄漏及削波。每种错误都必须触发对应检测项。另以 Rust 互操作测试验证 138 次逐路激励以及 22.2 两路低频的隔离。

## 复现

使用 Rust 1.98.0、Python 3.11 以上、NumPy、FFmpeg、ffprobe 和 mapac 0.4.0。Apple 对照需要具备 APAC 解码能力的 macOS。运行程序只读本地输入。所有输出路径均用新文件，样本清单和原始媒体留在 Git 外。

将私人清单 `sources.local.json` 保存在仓库和分发目录之外，以下命令使用用户配置目录。仅允许本人读写这份文件。清单的 `id` 使用不含人名、曲名或文件名的代号。终端按测试顺序报告进度。原始报告保留编号、片段位置、长度和样本摘要，供本地复核，在 POSIX 系统上创建时仅限本人读写。分发时请生成[公开汇总](#公开汇总)。

验证脚本调用外部工具失败时只报告程序名和状态码。需要详细诊断时可在本机单独运行该工具，分享日志前先移除素材名称和路径。

`--encoder` 和 `--mapac` 接受现有可执行文件的路径。脚本在启动时解析为绝对路径，执行和计算摘要使用同一文件。重放报告时会校验测量脚本的组合摘要，须使用生成该报告时的同一版脚本。

```sh
cargo build --release --workspace --locked
export MAPAC=/absolute/path/to/mapac
export ENC="${CARGO_TARGET_DIR:-target}/release/mapac-enc"
export SOURCES="$HOME/.config/MacinEncode-APAC-Core/sources.local.json"
mkdir -p reports
cargo test --release --locked --workspace
cargo test --release --locked --test interop -- --ignored --nocapture
python3 -B -m unittest discover -s tools
python3 -B tools/qualify.py --encoder "$ENC" --mapac "$MAPAC" \
  --split dev --sources "$SOURCES" --out reports/dev.json
python3 -B tools/qualify.py --encoder "$ENC" --mapac "$MAPAC" \
  --split holdout --sources "$SOURCES" --out reports/holdout.json
```

开发检查可省略 `--sources` 只测合成输入，或加 `--rust-only` 只测独立解码器。完整的独立验收必须同时提供真实节目及两种解码结果。

私人 JSON 清单示例如下。文件路径相对清单目录，起点与长度按音频帧计。提供单个交错文件时，声道必须已按 APAC 排序，或通过 `indices` 列出各 APAC 目标声道对应的零基输入位置。也可按 APAC 顺序逐路指定单声道 PCM／FLAC。此多文件入口只供验收程序构造参考信号。APAC 输入由 mapac 保留声道顺序。

```json
[
  {"id":"D01","recording":"a","split":"dev","kind":"pcm","rate":48000,"channels":2,"start":0,"frames":192000,"files":["reference.flac"]},
  {"id":"H01","recording":"b","split":"holdout","kind":"apac","rate":48000,"channels":12,"start":96000,"frames":384000,"files":["multichannel.m4a"]}
]
```

长文件测试在支持稀疏文件的 macOS 本地卷执行。它生成带三个标记脉冲的 7.1.4 RF64，分别编码一分钟和一小时加 73 帧，比较峰值内存，并在两套解码器中定位校验。只用于验证内存和时间线。

```sh
python3 -B tools/long_stream.py --encoder "$ENC" --mapac "$MAPAC"
```

## 额外复核

尾段回归测试保留首次失败时的扫频信号。以下程序另用不同的频率、振幅与相位生成 140 组尾部扫频，沿用原验收规则。还可以把另一构建的完整 CAF 摘要与既有报告逐份对照。

```sh
python3 -B tools/tail_validation.py --encoder "$ENC" --mapac "$MAPAC" --out reports/edges.json
python3 -B tools/replay.py --encoder /path/to/other/mapac-enc --mapac "$MAPAC" \
  --sources "$SOURCES" reports/dev.json reports/holdout.json reports/edges.json
```

完整节目验证须使用本地已获准使用的离散 APAC 节目，暂存目录需能容纳三份全长 Float32 PCM 和一份 APAC 输出。验证时每个中间文件只用于本次对照，结束后清理。此补充检查测量完整时间线、两套解码器的一致性和整段信噪比。

```sh
python3 -B tools/full_program.py --encoder "$ENC" --mapac "$MAPAC" \
  --source /path/to/source.m4a --scratch /path/to/scratch --out reports/whole.json
```

## 公开汇总

原始报告只用于本地复核。以下示例使用 0.2.0 的候选表，读取同一次验收的 `dev.json`、`holdout.json`、`edges.json`，如有 `rate-summary.json` 也会包含目标码率统计。

```sh
mkdir -p artifacts
python3 -B tools/public_validation.py --reports reports \
  --out artifacts/mapac-enc-v0.2.0-validation-public.tar.xz
```

分享包仅含 `summary.json` 和这份汇总的 `SHA256SUMS`。汇总列出用例数、通过数、节目数及各布局的共同建议码率。节目编号、帧数、时间位置、逐条测量及音频摘要留在本地。重放与重新判定需要原始报告和匹配版本的脚本。

## 0.2.0 封装和码率验证

沿用上文的 Rust 版本和独立解码器。编译单遍示例作为流式入口。以下命令中的报告路径都必须是新文件。

```sh
cargo build --release --locked -p macinencode-apac-io --example stream
export STREAM="${CARGO_TARGET_DIR:-target}/release/examples/stream"
python3 -B tools/verify_modes.py --encoder "$ENC" --mapac "$MAPAC" \
  --stream "$STREAM" --out reports/modes.json
```

`verify_modes.py` 覆盖 7 种布局、44.1／48 kHz、默认高音质 VBR／文件两遍目标码率／流式单遍目标码率、预卷开关、3 种输出，共 252 项。目标测试采用每声道 172,000 bit/s 乘以声道数作为**整条音轨**的命令行输入。它只是一组测试值。每份输入都含声道标记、相关信号和宽带瞬态。检查首尾裁剪、声道隔离、双解码器误差、实际预卷及频带工具计数。使用 `--compare reports/modes.json` 和另一构建、另一输出路径，可比较整文件及解码摘要。

`verify_container.py` 单独读取 CAF 块或 MP4 样本表，核对偏移、时间、配置和预卷分组。将每个包的四字节大端长度和内容按顺序送入 SHA-256。同一条件下，三种封装的配置、包摘要及冻结精度 Rust PCM 摘要都须一致。整文件摘要仅在相同扩展名和相同编码参数之间比较。

### 短片段、静音和孤立脉冲

在同一套构建上执行以下补充测试。输入信号由脚本生成，输出为 M4A。它们与完整节目的通过率分开统计。

```sh
python3 -B tools/verify_rate_edges.py --encoder "$ENC" --mapac "$MAPAC" \
  --stream "$STREAM" --markers --out reports/rate-edges.json
```

- `edges` 包括单帧、全静音、一秒静音接两秒噪声、相同噪声接一秒静音，以及对两秒噪声指定最小和最大合法目标。分别测文件和流式、预卷关和开，共 24 项。按容器中实际包长复算码率，核对返回值、告警和双解码器结果。全静音时还检查没有额外填充。保留所有超差实值。
- 加上 `--markers` 时，对 14 种采样率和布局组合各测三个候选码率、两种输入方式和两种预卷设置，共 168 项。逐声道检查脉冲位置和串音。`pre_peak` 为两路解码结果中起音前 1,024 帧的最大绝对值，`early_pre_peak` 排除紧邻起音的 256 帧。报告使用线性幅值，正数可用 `20 × log10(幅值)` 换算成 dBFS。真实节目没有已知为静音的脉冲前区间，因此单独用这些信号测前回声。

### 完整节目的候选码率

片段回放使用 `SOURCES`。完整节目测量和汇总都使用单独的整段清单 `PROGRAMS_V02`，两者格式相同。复核 [0.2.0 结果](results-v0.2.0.md#失败和回归)时，VBR 片段保留 H07。整段独立验收用 H11 替换 H07，H07 的整段结果仅做回归，单独保存，不计入推荐值。两个脚本都按传入的清单选取节目，不会自动替换或排除回归录音。自行复测时请固定自己的独立整段清单。

`qualify_rate.py` 只适用于已获准处理**整段录音**的本地素材。它复用清单的来源、分组和声道顺序，忽略短片段的起止范围。每套音轨的分轨必须等长。每次处理一个输出，临时目录需容纳一份输入 PCM、两份解码 PCM 和当前压缩文件。原文件只读，私有路径不进入报告。

```sh
export PROGRAMS_V02="$HOME/.config/MacinEncode-APAC-Core/programs-v0.2.0.local.json"
export SCRATCH=/absolute/path/to/scratch
python3 -B tools/qualify_rate.py --encoder "$ENC" --mapac "$MAPAC" \
  --stream "$STREAM" --sources "$PROGRAMS_V02" --split dev --modes file --preroll off \
  --scratch "$SCRATCH" --out reports/calibration.jsonl
python3 -B tools/qualify_rate.py --encoder "$ENC" --mapac "$MAPAC" \
  --stream "$STREAM" --sources "$PROGRAMS_V02" --split holdout \
  --scratch "$SCRATCH" --out reports/programs.jsonl
```

`--ids H01 H02` 可只测指定的匿名来源，`--points 0 1` 可挑选由低到高的候选点。`--container` 默认为 m4a，`--modes` 默认包含 file 和 stream，`--preroll` 默认测 off 和 on 两种情况。首行保存身份、参数和来源编号；中间逐行保存独立测量；末行必须有 `complete=true` 和实测项数。任何候选未达标时，测试程序保留记录并返回 1。这与编码器产出完整文件但码率超差时的成功返回不同。

候选表和门槛见 [rate_targets.json](../tools/rate_targets.json)。这些是本项目给出首批推荐值的筛选条件，不是 APAC 的格式约束或听感承诺。高音质 VBR 的 [discrete-sq-v1](../tools/thresholds.json) 独立保留。目标码率模式在独立整段节目上的推荐条件如下。

- 按实际包总长除以有效时长，与设置值的有符号相对偏差须落在 ±2% 内。只对实测配置逐项判断，不把超差文件当成通过，不为静音填充。
- 元数据、帧数、声道和双解码器逐样本容差与高音质模式相同。全静音声道必须精确为零。
- Rust 解码整段 SNR 至少 35 dB。逐声道、逐解码器 SNR 至少 28 dB，或残差 RMS 不超过 −120 dBFS。对满足上文条件的活跃 1,024 帧分段，按 Rust 解码结果逐声道从低到高排序，取零基序号 `floor(分段数 / 100)`，SNR 至少 18 dB。另列最差分段和位置。活跃频带的整段能量偏差至多 1.5 dB。
- 只有同布局、同采样率、同输入方式和同预卷配置下的所有选定独立节目均通过，才把该点列为实测建议。未测组合不作推断。合成数据、短片段和流末长静音另列，不能代替整段节目。编解码后再编码的节目只能衡量本轮额外损失。

### 汇总推荐值

用 `python3 -B tools/rate_summary.py --sources "$PROGRAMS_V02" --out reports/rate-summary.json reports/programs.jsonl` 汇总完整 holdout。最后也可以传递按来源或测试点分开的多份 JSONL。汇总器检查所有输入属于同一套构建和规则，拒绝漏项、重复、被截断的报告以及同一来源的 PCM 摘要变化。传入清单时，逐一核对节目编号、采样率、声道数和来源类型（PCM 或 APAC），忽略短片段的起止范围。它列出每个候选的失败原因，并在每种布局与采样率下选出文件与流式、预卷开关均通过的最低实测候选值。最低实测通过值不代表可用码率的下限。

`lowest_bps_by_mode` 分别列出文件和流式在两种预卷设置下都通过的最低候选值。`lowest_common_bps` 要求四种组合在同一个候选值上全部通过。每个候选点的 `modes` 按输入方式和预卷开关列出实际码率、有符号偏差范围、最低整段 SNR、需要按相对误差判断的声道中两套解码器的最低 SNR、分段低分位和最差频带偏差。声道的原始 SNR 及绝对残差仍在 JSONL 的 `speakers` 数组中。汇总时从包长和帧数复算码率及偏差，并按报告中的逐声道指标、整段 SNR 和解码器差异重新判定。若通过标志或失败原因与复核结果不一致，汇总会报错。

### 超过 4 GiB 的实写测试

常规单元测试用虚拟包长检查跨界偏移，另有一个显式启用的实写测试。将 `MAPAC_LARGE_SCRATCH` 指向至少有 6 GiB 可用空间的临时目录，`MAPAC` 仍指定解码器绝对路径。运行 `cargo test --release --locked --test large_mp4 -- --ignored --nocapture`。测试逐块生成 22.2 信号，不保存源 PCM。检查扩展长度的 `mdat` 和最后一个 `co64` 偏移，读回末尾窗口，校验最后一个声道的末帧标记。临时 MP4 随测试结束清理。

### macOS 预卷整包上限

可选诊断 `python3 -B tools/probe_preroll.py --encoder "$ENC" --mapac "$MAPAC" --out reports/preroll-probe.json` 使用生成的噪声，组合语法完整的前一帧和当前核心帧。在声道数 × 4,096 字节处分别测试少一字节、等于上限和多一字节。先验证独立解码成功，再记录 Apple 参考端的返回值。此处故意包含超限的探针，与正常编码器写出的文件分开统计。测量结论只适用于实际验证的系统版本。

## 未公开的材料

验收所用的原始 PCM、压缩音频、素材清单和逐条测量报告只保存在本地，不随仓库分发。[0.2.0 验收记录](results-v0.2.0.md)和 [0.1.0 历史记录](results.md)中的录音编号是匿名代号。

合成信号由仓库内的脚本生成，不依赖这些材料。复测完整节目时，请按上文格式为自己有权使用的录音编写清单。不同素材得到的码率和音质数值会与验收记录不同。

## 0.3.0 同码率比较规则

以 0.2.0 正式二进制为参考。保留 v1 表和全部原门槛。开发扫描在相关脚本中传入 `--policy tools/rate_targets_dev.json`。按录音分组，参与调参的来源只进回归集。先从同一份输入独立汇总两版，再由 `compare_rate.py` 配对。正式比较需传入冻结的完整清单、候选策略和各自的全部 JSONL。遗漏任何组合均不能出结论。

- 将输入摘要、帧数、布局、采样率、输入模式、封装、预卷设置、目标档位全部相同的记录配对。包含实际预卷的载荷差以旧版为分母，超过 0.1% 的点须重测。原有单文件 ±2% 达标不代表可以配对。
- 在 48 kHz 双声道 192/256、5.1 512/768、7.1.4 1024/1536 kbps 下，将非 LFE 的 125 Hz 至 12.5 kHz 频带能量求和，以相同窗口的实际残差能量为分母。每份节目按档位计算两版 SNR 差，再按布局、模式与预卷分为 12 组。组中位数的中位数要求至少增加 0.5 dB，任何组下滑不能超过 0.25 dB。LFE 另报，不能抵消主声道退化。
- [版本比较策略](../tools/comparison.json) 在优化前固定。逐声道 SNR 和低 1% 分段的额外损失分别限制为 2、3 dB，达到绝对残差门槛时除外。弱声道残差、频带变化、静音泄漏和旧版通过点另行核查。这些是本次工程筛选规则，不能据此推断可听差异。未过低档可保留在结果中，推荐值仍按独立整段四种组合的原规则筛选。
- Apple 对照在 macOS 使用 `python3 -B tools/benchmark_apple.py --encoder "$ENC" --mapac "$MAPAC" --preroll --inspect-packets 16 --out "$PRIVATE/apple.jsonl"`。默认 24 个合成点，也可用 `--sources` 处理已授权的整段节目。按各自有效区间裁剪，按实际载荷记录曲线坐标，分别记录预卷、失败与不匹配。包分析仅覆盖所请求的开头 N 包。
- 性能在同机同盘以 release 单线程文件两遍计时，固定完整节目、封装与码率，关闭 Fast-Start。选 48 kHz 双声道、5.1、7.1.4、22.2 各一份，预卷分别开关，每版交替至少四轮。以各组旧版耗时中位数除以新版耗时中位数，八组中位数至少 1.5，目标 2。报告最慢一组。VBR 和单遍另报。

### 完整复测顺序

准备 Rust 1.98.0、Python 3.11 以上、NumPy、FFmpeg、ffprobe 和 mapac 0.4.0。将 `OLD` 指向 0.2.0 正式版 CLI，`OLDSTREAM` 指向旧版单遍示例。新版对应 `ENC` 和 `STREAM`。另设 `MAPAC`、`SOURCES`（旧版 VBR 片段清单）、`PROGRAMS`（独立整段清单）、`PRIVATE`（仓库外的私有目录）和 `SCRATCH`（有足够空间的临时目录）。以下命令均使用新的输出路径。

先用前文的高音质验证命令，分别在 `$PRIVATE/old` 和 `$PRIVATE/new` 生成两版的 `dev.json`、`holdout.json` 与 `edges.json`。片段清单保留原 16 段。在 0.3.0 的整段清单 `PROGRAMS` 中，用 H12 替换 0.2.0 的 H11，继续单列 H07 做回归。两个编码器在完全相同的这十份节目上重测。

```sh
umask 077
mkdir -p "$PRIVATE/old" "$PRIVATE/new"
python3 -B tools/replay.py --encoder "$ENC" --mapac "$MAPAC" --sources "$SOURCES" \
  "$PRIVATE/old/dev.json" "$PRIVATE/old/holdout.json" "$PRIVATE/old/edges.json"
python3 -B tools/replay_matrix.py --scope vbr --encoder "$OLD" --out "$PRIVATE/old/vbr.json"
python3 -B tools/replay_matrix.py --scope vbr --encoder "$ENC" \
  --compare "$PRIVATE/old/vbr.json" --out "$PRIVATE/new/vbr.json"
python3 -B tools/verify_fast_start.py --encoder "$ENC" --mapac "$MAPAC" --out "$PRIVATE/new/front.json"
python3 -B tools/verify_rate_edges.py --encoder "$ENC" --stream "$STREAM" --mapac "$MAPAC" \
  --markers --policy tools/rate_targets_v2.json --out "$PRIVATE/new/boundaries.json"
```

同版本的五平台重放在参考机生成 `platform.json`，其他平台加 `--compare` 指向该文件。无 NumPy 的机器可使用 `portable_replay.py`。可移植包只包含合成 PCM 和测试参数，不发送任何真实素材。

```sh
python3 -B tools/replay_matrix.py --scope platform --encoder "$ENC" --stream "$STREAM" \
  --out "$PRIVATE/platform.json"
python3 -B tools/portable_replay.py --export "$PRIVATE/platform.json" --archive "$PRIVATE/fixtures.zip"
python3 -B tools/portable_replay.py --archive "$PRIVATE/fixtures.zip" \
  --encoder "$ENC" --stream "$STREAM" --out "$PRIVATE/replayed.json"
```

完整节目可以按来源拆成多份 JSONL。不同构建放入独立目录，各自汇总时传入冻结的清单。下方示例每版使用一份 JSONL。低档未通过时 `qualify_rate.py` 会返回 1，先检查末行是否完整。只有完整的结果可以进入汇总。

```sh
mkdir -p "$PRIVATE/old/full" "$PRIVATE/new/full"
python3 -B tools/qualify_rate.py --encoder "$OLD" --stream "$OLDSTREAM" --mapac "$MAPAC" \
  --sources "$PROGRAMS" --split holdout --policy tools/rate_targets_v2.json \
  --scratch "$SCRATCH" --out "$PRIVATE/old/full/all.jsonl"
python3 -B tools/qualify_rate.py --encoder "$ENC" --stream "$STREAM" --mapac "$MAPAC" \
  --sources "$PROGRAMS" --split holdout --policy tools/rate_targets_v2.json \
  --scratch "$SCRATCH" --out "$PRIVATE/new/full/all.jsonl"
for side in old new; do
  python3 -B tools/rate_summary.py --sources "$PROGRAMS" --policy tools/rate_targets_v2.json \
    --out "$PRIVATE/$side/rate-summary.json" "$PRIVATE/$side/full/"*.jsonl
done
python3 -B tools/compare_rate.py --sources "$PROGRAMS" --policy tools/rate_targets_v2.json \
  --baseline "$PRIVATE/old/full/"*.jsonl --candidate "$PRIVATE/new/full/"*.jsonl \
  --out "$PRIVATE/paired.json"
python3 -B tools/benchmark_speed.py --baseline "$OLD" --encoder "$ENC" --mapac "$MAPAC" \
  --sources "$PROGRAMS" --ids H03 H04 H06 H10 --scratch "$SCRATCH" --out "$PRIVATE/speed.jsonl"
```

性能工具依赖 macOS 的 `/usr/bin/time -l`。计时包括预分析、读取、全部试算、封装和落盘。每组至少交替四轮，核对同一版本的重复输出摘要，计时区间不含生成输入、解码、文件摘要或评分。运行期间暂停其他重负载测试。

### Apple 对照和盲听

`benchmark_apple.py` 默认使用合成信号。可传入 `--sources "$PROGRAMS" --split holdout --ids H02 H03 H04 H06 H09 H10` 测完整节目。不同曲线报告须使用相同编码构建、系统和策略。绘图工具只导出布局、采样率、来源类别以及实测坐标。

```sh
python3 -B tools/rd_curves.py "$PRIVATE/apple.jsonl" --out "$PRIVATE/curves.html"
```

人工验收另需 SciPy、h5py 和本地 48 kHz 的 SimpleFreeFieldHRIR SOFA 文件。使用球坐标角度、面向正前方、上方为 Z 轴，要求两耳延迟已包含在脉冲响应内。工具从复测合格的包序列中按有效帧截取相同区间。选择通过率控与解码检查的低档和较高档，即使低档未获推荐也可检查其失真。多声道按固定扬声器角度做双耳卷积，低频效果声道按正前方处理。试听副本以整段均方根匹配并统一留出峰值余量。客观测量始终保留原始电平。

```sh
python3 -B tools/prepare_listening.py --baseline "$OLD" --encoder "$ENC" --mapac "$MAPAC" \
  --baseline-reports "$PRIVATE/old/full" --candidate-reports "$PRIVATE/new/full" \
  --sources "$PROGRAMS" --scratch "$SCRATCH" --sofa "$SOFA" \
  --pair H03@192000 --pair H03@256000 --pair H04@512000 --pair H04@768000 \
  --pair H06@1024000 --pair H06@1536000 --out "$PRIVATE/listening" \
  --key "$PRIVATE/key.private.json" --discrete
python3 -B tools/reveal_listening.py --key "$PRIVATE/key.private.json" \
  --ballot "$BALLOT" --out "$PRIVATE/verdict.private.json"
```

只将 `listen.html` 用于本地试听。R 为参考，A 和 B 每组随机排列。评分文件须与同一批映射匹配。对听者认为有退化的片段换序复测。未完成或无法判断时保留候选状态。可选的 `discrete.zip` 是未做试听增益调整的离散片段。试听结束后清理临时音频。

用下面的命令从同一构建的片段报告和整段汇总导出 0.3.0 的公开统计。若缺少整段汇总，程序会停止。

```sh
mkdir -p artifacts
python3 -B tools/public_validation.py --reports "$PRIVATE/new" \
  --policy tools/rate_targets_v2.json --require-rates \
  --out artifacts/mapac-enc-v0.3.0-validation-public.tar.xz
```

### 私有试听音频包

已有一批通过 `--discrete` 生成的试听材料时，可以直接从该批次导出两个 ZIP。此操作不会重新随机排列 A/B，也无需读取揭盲映射。两包的音频统一使用 48 kHz Float32 CAF。耳机包逐样本保留页面使用的双声道数据，离散包保留原始声道布局和电平。两包都含评分表、说明和校验和。请在试听结束后将填写好的 `scores.csv` 和设备信息交给复核者。

```sh
python3 -B tools/package_listening.py --session "$PRIVATE/listening" --out "$PRIVATE/audition"
python3 -B tools/reveal_listening.py --key "$PRIVATE/key.private.json" \
  --ballot "$SCORES" --device "$DEVICE" --out "$PRIVATE/csv-verdict.private.json"
```
