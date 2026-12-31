# 编码常量来源

项目代码采用根目录 LICENSE 所列的 MIT 许可。保留在 `crates/macinencode-apac-core/data/` 的数据文件逐字节取自 [MacinDecode-APAC-Core 19e30e3](https://github.com/SakuzyPeng/MacinDecode-APAC-Core/tree/19e30e3355c296386853af5407621ff26bf605e3)，构建时校验文件摘要。

- `sq-codebooks.json` 含频谱和比例因子 Huffman 码字、码长以及 44.1 / 48 kHz 长短窗频带边界。原始来源为 [vo-aacenc 的 aac_rom.c](https://github.com/mstorsjo/vo-aacenc/blob/a277487e051e92e99a532294eed3c673f4d879f2/aacenc/src/aac_rom.c)。从成对打包的表拆出码长，按索引展平并转换为 JSON。文件内保留原始来源、摘要及转换说明。构建脚本将其转换为 Rust 常量。
- `sq-math-v2.json` 含按独立公式计算的反量化电平、比例因子、正弦窗、调制系数和 FFT 旋转因子（[生成器](https://github.com/SakuzyPeng/MacinDecode-APAC-Core/blob/19e30e3355c296386853af5407621ff26bf605e3/scripts/generate_sq_math.py)，MIT，Copyright (c) 2026 SakuzyPeng）。本项目根据公式实现前向分析。构建和运行无需安装解码器或 Apple SDK。
- `cac-codebooks-measured-v1.json` 是同一提交内以 AudioConverter 公开接口的受控测量重建的增益和重复次数码表，保留原始来源说明。`cac-math-v1.json` 由[独立公式](https://github.com/SakuzyPeng/MacinDecode-APAC-Core/blob/19e30e3355c296386853af5407621ff26bf605e3/scripts/generate_cac_math.py)生成。编码器以对应矩阵的转置做前向变换，使用解码方向的矩阵复核原声道误差。两份数据来自 MacinDecode-APAC-Core，MIT，Copyright (c) 2026 SakuzyPeng。
- `aac-sfb-tns-v1.json` 的 TNS 频带限制来自 vo-aacenc，适用下面的 VisualOn 许可。构建时核对 44.1 / 48 kHz 的频带划分和 SQ 一致。`tns-math-v1.json` 中的反射系数由[正弦公式](https://github.com/SakuzyPeng/MacinDecode-APAC-Core/blob/19e30e3355c296386853af5407621ff26bf605e3/scripts/generate_tns_math.py)生成，保留生成器和精度标识（MIT，Copyright (c) 2026 SakuzyPeng）。

## VisualOn

Copyright 2003-2010, VisualOn, Inc. Licensed under the Apache License, Version 2.0. See [LICENSES/Apache-2.0.txt](LICENSES/Apache-2.0.txt). The vo-aacenc NOTICE reads:

> Additional Codecs
> These files are Copyright 2003-2010 VisualOn, but released under
> the Apache2 License.

## Rust dependencies

`tools/package_cli.py` 使用 Cargo.lock 和本地 Cargo 元数据核对锁定的外部依赖，将各 crate 随附的许可、版权与作者文件汇集为分发包里的 `LICENSES/Rust-dependencies.txt`。完整集合包含其他平台及构建测试所用的依赖。
