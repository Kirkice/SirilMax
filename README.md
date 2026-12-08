# Siril Max

Siril Max 用 Rust + GPUI 重写 Siril 0.99.11（`5a770750`），不依赖原 Siril 程序运行。功能、处理结果与文件／脚本兼容性仍以该版本为验收基准。

默认桌面以图像为主；借鉴 SkillRider 的深色配色、字形和线框图标，不沿用它的布局。处理工具从顶部打开，参数面板和日志默认收起。`--classic-ui` 保留旧版 Siril Max 布局，用于界面对照。**当前尚未实现完整的上游功能。**

## Windows 快速开始

需要 Rust 1.95、MSVC 构建工具和 Windows SDK。在仓库根目录运行：

```powershell
cargo run --locked -p siril-max
cargo run --locked -p siril-max -- ./image.fit
cargo run --locked -p siril-max -- --classic-ui
cargo run --locked -p siril-max --bin siril-max-cli -- inspect ./image.fit
cargo run --locked -p siril-max --bin siril-max-cli -- -d ./images -s ./commands.ssf
cargo test --workspace --locked
```

可用 **Open / Ctrl+O**，或拖一个图像或序列文件到图像区。支持未压缩主 HDU 的单通道及三平面 RGB（BITPIX 8、16、32、−32、−64），原片只读。线性预览可以切换 FITS 头里的 MIPS 阈值和全图最小／最大值；RGB 可分别看各通道。长边超过 4096 像素时暂用缩小预览，真正原尺寸的 1:1 模式不对这类图片开放。

**Save As / Ctrl+Shift+S** 可以用源位深和缩放另存当前主图像。不保存压缩 FITS，也不丢弃输入文件的扩展 HDU 来强行保存。可打开由独立 FITS 帧组成的 `.seq`、SER 视频及其 `.seq` 描述文件，在 Sequence 页切换帧。SER 中的 Bayer 素材目前按单通道显示。

图像下方可切换适合窗口 / 1:1、RGB 通道和显示阈值。打开序列后可直接跳到首帧、末帧，或用左右方向键逐帧切换。**Ctrl+J** 展开或收起日志，**Esc** 收起当前工具（若没有打开的工具，则收起日志）。

点击顶部 **Convert**，添加或拖入图像，再点 **Convert to sequence…**。选择一个新 `.seq` 路径后，程序写入编号 FITS 帧，完成后自动打开序列。不覆盖现有文件；SER 输出、转换时去马赛克、符号链接和修改起始编号尚未接入桌面。

**Pre-processing** 支持使用主偏置、暗场、平场校准普通 FITS 图像及序列，生成 `pp_` 输出。**Registration** 对普通 FITS 序列可用全局星点单应性、仿射或平移变换生成 `r_` 序列。仅平移模式不重采样；它和框选区域的 DFT 模式只将平移写入 `.seq`。尚未与原版逐像素对照。**Stacking** 支持求和、带可选像素拒绝的平均、中值、逐像素最大值和最小值。平均和中值支持四种归一化，平均可按背景噪声加权；可按 `.seq` 中的配准指标筛选帧。中值不使用平移量。脚本目前支持 `requires`、`cd`、`load`、`save`、`close` 及部分 `preprocess`／`register`／`stack` 参数，未移植命令会报错而不是跳过。

## 原版对照

叠加对照工具接受固定基准 `siril 0.99.11-5a770750` 的 CLI，并输出像素和元数据差异。仅有本项目的 CLI 时可用 `--candidate-only` 做冒烟测试，不视为通过对照。

```powershell
python tools/parity_stack.py --reference ./reference/siril-cli.exe --candidate ./target/debug/siril-max-cli.exe
```

原版构建及 WSL 对照方式见 [固定版本对照构建](docs/REFERENCE.md)。

## 结构与许可

- `crates/siril-core`：Rust 实现的 FITS、预览、`.seq` 和 SER 逻辑；文件保存使用 `tempfile` 在目标目录安全写入。
- `crates/siril-max`：GPUI 桌面程序及诊断 CLI。工作台使用独立绘制的线框图标；内置 Geist 和 JetBrains Mono 的许可证见 `crates/siril-max/assets/fonts/`。
- [开发交接](HANDOFF.md) · [复刻里程碑](docs/PARITY.md)

按 [GPL-3.0-or-later](LICENSE) 发布。上游 Siril 贡献者见 [SIRIL-AUTHORS](docs/SIRIL-AUTHORS.txt)，最初仓库的 MIT 声明保留在 [LICENSE-MIT](LICENSE-MIT)，不适用于移植代码。
