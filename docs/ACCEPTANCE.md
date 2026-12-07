# 逐项验收清单

[固定提交与构建记录](REFERENCE.md)规定唯一行为基准。使用同一输入、同一命令或同一 GUI 操作，在隔离的工作目录运行原版和 Rust 程序。整数 FITS 像素必须逐值相同；当前归一化浮点夹具固定绝对容差为 `1e-7`。同时比较契约内的尺寸、位深、通道、元数据、错误和副作用。只允许事先明确的非确定性差异（例如输出的文件创建时间），不以整份 FITS 字节的哈希代替语义比较。

## 生成

在项目根目录用 PowerShell 执行。变量指向原版源码目录、WSL 发行版名和 WSL 内原版 CLI 路径（见构建记录）。格式夹具和 GUI 取证需要 Python Pillow。

```powershell
cargo build --workspace --locked --offline
$Candidate = './target/debug/siril-max-cli.exe'
python tools/parity_stack.py --suite all --upstream $ReferenceSource --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-workflow-reference.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-workflow-reference.json --candidate $Candidate > target/parity-checklist.json
```

也可用 `--reference <原版可执行文件>` 做原生 CLI 对照。清单工具拒绝冒烟报告、不同候选二进制或过期测试脚本的报告。无报告可生成 `not_run` 清单。普通模式遇到失败返回 1；`--require-all` 在有未验收条目时返回 2。目前严格门禁未通过。

## 结构与当前范围

- 原版入口来自 `tools/parity_inventory.py`：去重后的 72 个动作、421 个具名控件信号绑定、32 个快捷键、118 个命令、6 个 CLI 选项、5 份安装的英语脚本（其中一份来自 `3rdparty/scripts/en`）。
- [acceptance.json](acceptance.json) 记录部分实现及待扩展范围，例如动态 GUI、文件格式、WCS 和脚本端到端。静态入口可能指向同一行为，也不代表穷尽所有行为，不能据此计算复刻百分比。
- `compare/...` 条目附原版实测证据。当前 **168/177** 项通过：原有 158 项没有回归，新增格式／转换通过 10 项、失败 3 项；5 份原版脚本的 6 个最终产物对照未通过。父级入口不因样例通过而自动整体验收。
- `--suite formats` 单独跑格式；`--suite shipped --upstream $ReferenceSource` 从固定 Git 提交原样读取脚本，两端脚本退出码和期望产物独立记录。完整对照见 [复刻进度](PARITY.md)。

### GUI 取证（非验收）

```powershell
python tools/parity_gui_probe.py --candidate ./target/debug/siril-max.exe --reference-wsl $Distro $ReferenceGui $ReferenceCli --out target/gui-parity-probe
```

WSL 需要 `xvfb`、`xauth`、`xdotool`、`x11-apps`。原版已采集空窗口和打开同一 FITS 的截图；候选端曾观测到正确的文件标题，但当前环境未稳定取得有效的 GPUI 窗口画面。报告不会把这些结果计入 CLI 通过数。Windows GUI 仍需原生同平台基准与可用的交互桌面，核对默认值、焦点、启用状态、撤销、取消和错误。
