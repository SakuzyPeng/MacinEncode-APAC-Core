# 开发说明

使用 Rust 1.98.0。工作区包含核心库 `macinencode-apac-core`、文件库 `macinencode-apac-io` 和命令行程序 `mapac-enc`，职责划分见[库接口](library.md)。

## 构建与测试

```sh
cargo build --release --locked -p mapac-enc
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
```

测量脚本的单元测试需要 Python 3.11 以上和 NumPy。

```sh
python3 -B -m unittest discover -s tools
```

以下命令生成一秒双声道测试音。目标文件必须尚不存在。

```sh
cargo run --release --locked --example stereo -- demo.caf
```

## 互操作测试

互操作测试默认跳过，需要 [MacinDecode APAC Core](https://github.com/SakuzyPeng/MacinDecode-APAC-Core) 的 mapac 0.4.0。将 `MAPAC` 指向可执行文件的绝对路径。在 macOS 上还会运行 Apple AudioToolbox 对照。

```sh
MAPAC=/path/to/mapac cargo test --release --locked --test interop -- --ignored
```

超过 4 GiB 的实写测试和完整的客观测量见[复测方法](qualification.md)。

## 本地打包

打包需要干净的工作区和 Python 3.11 以上。脚本离线构建，先用 `cargo fetch` 下载全部平台的锁定依赖。

```sh
cargo fetch --locked
python3 -B tools/package_cli.py --out-dir artifacts
```

生成的主机 CLI 压缩包名为 `mapac-enc-vVERSION-TARGET.tar.gz`，包含中文使用说明、构建身份、文件摘要和许可文本，其中 `LICENSES/Rust-dependencies.txt` 汇集锁定依赖的许可声明。脚本不上传文件。

打包前请将素材、原始报告和试听文件放在分发目录之外。脚本递归检查输出目录，拒绝符号链接、散放的 `.json` 和 `.jsonl` 文件、环境文件（保留 `.env.example` 和 `.env.sample`）、常见音频文件、试听包和以 `-validation.tar.xz` 结尾的原始验收包。检查依据是文件名和类型，无法识别任意压缩包的内容。只分享生成的 CLI 压缩包和[公开汇总](qualification.md#公开汇总)。
