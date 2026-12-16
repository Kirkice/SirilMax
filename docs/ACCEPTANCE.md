# 逐项验收清单

[固定提交与构建记录](REFERENCE.md)规定唯一行为基准。使用同一输入、同一命令或同一 GUI 操作，在隔离的工作目录运行原版和 Rust 程序。整数 FITS 像素必须逐值相同；当前归一化浮点夹具固定绝对容差为 `1e-7`。同时比较契约内的尺寸、位深、通道、元数据、错误和副作用。不以整份 FITS 字节的哈希代替语义比较。用户批准的上游缺陷例外逐项登记，不修改原始对照结果、不放宽整数容差；只有独立复验达到已批准条件才记为 `approved_deviation`。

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
- `compare/...` 条目附原版实测证据。历史较小范围对照为 **239 项通过、3 项批准差异、无未通过用例**（安装相机编解码 DLL，提供三个相机夹具），不是当前全量结果；最新专项结果见下文及 [DONE.md](DONE.md)。PGM／PPM 的 8 位夹具按用户批准的例外验收：原版二进制哈希须匹配 [acceptance.json](acceptance.json)，独立解码源图后须与候选 FITS 零差异，并核对布局和 `ROWORDER`。原始不一致与重复性结果均保留。父级入口不因样例通过而自动整体验收。
- 用 `--group`（可重复）仅复跑所选套件中的指定组；例如 `--suite formats --group format-pgm --group format-ppm` 会同时记录 PNM 原版本身的重复性。`--suite formats` 单独跑所有格式；`--suite shipped --upstream $ReferenceSource` 从固定 Git 提交原样读取脚本。报告对每个产物分别记录 `fits` 和 `runtime`；两者均通过才验收该产物。Ha/OIII 须写出两个匹配的 FITS，并以退出码 1 在第 79 行报告 `OIII_result` 不存在；提前失败或跳过像素比较都不算通过。`shipped_stages` 另列 OSC 中间 FITS 的诊断对照，不计入最终产物通过数。完整对照见 [复刻进度](PARITY.md)。

### 单张图降噪（CLI 与桌面，部分实现）

`tools/parity_stack.py --suite denoise` 使用固定原版运行相同脚本；每次处理都重新打开输入图。中值滤波（3 至 15 的奇数核、边缘与调制）有 27 个输出对照；去绿 SCNR 有 8 个 RGB 输出对照；另有 3 个参数／无图错误对照。这些夹具均通过。尚未验证所有图宽下的浮点 SIMD 边缘行为；Rust 只访问图内样本。

`fixbanding` 实现确定性的水平方向、启用高光保护。6 项条带对照中 5 项直接逐样本通过；16 位 RGB 的 `fixbanding 0.65 1.5` 因固定版 `process_fixbanding` 用 `malloc` 分配 `struct banding_data` 时未初始化 `applyRotation` 而踩中非零堆残留（触发垂直旋转），已按用户批准登记为确定性批准差异（`fixbanding-uninitialized-rotation`）：同时校验 Rust 输出与显式水平校正 0 像素差、固定版输出与显式垂直校正 0 像素差。

桌面两种布局的 `Denoise` 面板已接入中值、SCNR 和高光保护条带校正（显式水平／垂直选项）。`Apply` 在内存中生成单张图或叠加结果，`Undo last filter` 可恢复上一步，`Save As` 才写盘。不支持直接就地修改序列帧。两种布局各通过 5 项独立桌面启动／打开冒烟测试，这 5 项未模拟点击滤镜或验收原版对话框。本轮补齐中值 1–10 次迭代（交替写回，偶数次保留原缓冲未写边缘）及条带高光保护开关（桌面默认关，脚本仍开）。用固定源码诊断副本显式传入桌面参数，三种 RGB 位深各比较 7 份输出，21/21 在原容差内；整数全部逐样本相等，最大浮点差为 5.97e-8。此项验证参数到 FITS 的处理，不是原版 GUI 点击验收，也不豁免 CLI 失败。完整撤销／重做历史仍未对齐。

PSF 修复与条带方向校验接入后重新运行全量 CLI 及发布清单：286 项中 **282 通过、4 项批准差异、0 项失败**。工作区 78 项测试全部通过。报告见 `target/recheck-qr/all-final.json` 与 `gate-approved.json`。两种布局各 5 项开图／启动冒烟及 GPUI 交互测试均通过。

三帧 Colmic M20 的 **4/4 份 OSC 脚本**已复验通过。Ha 帧中的窄星使六参数 PSF 求解的正规方程失去有效秩，仅恢复检星数仍不能恢复星心。改为对雅可比直接做列主元 QR，在三角因子上解阻尼步，并对齐 PSF 数值运算的舍入顺序。同一块 20×20 数据、同一初值，十次迭代后的中心已复现原版；未对图像或坐标做特判。重新从原始裁切跑四份原样脚本，60 个中间 FITS 全部零差；5 个最终 FITS 中 4 个零差，Drizzle 的最大绝对差为 9.32e-10（限值 1e-7）。已比较的元数据与退出码均一致；HaOIII 双方均先写出两份产物，再在脚本末尾报错退出 1。报告位于 `target/recheck-qr/OSC_*-final.json`。这不涵盖实拍单色脚本。

条带方向的独立复验：同一固定版二进制、同一 16 位 RGB 输入和参数，在 `fmedian` 之后运行 `fixbanding 0.65 1.5` 与显式水平的参考输出逐样本一致；在原降噪套件的脚本中运行它则与显式垂直逐样本一致。横纵之间有 1,442 个样本不同，最大差 16,723。原版命令未初始化 `applyRotation`，不是滤镜在已指定方向下计算错误。Rust 不模拟未初始化内存；按用户批准以双重精确像素校验（`fixbanding-uninitialized-rotation`）登记为批准差异。

两种布局新增 GPUI 点击回归：在渲染后的控件中心点击开图、Denoise、Median、Apply、另存、Undo、再次另存。对话框由测试平台响应，保存的 FITS 在磁盘上逐通道与原版 `fmedian 3 1` 的输出、撤销前的输入分别比对；输入文件未被改写。两项均通过。这不是原生 Windows 双程序对照，也不涵盖 SCNR、条带或多步撤销。

### 高级滤镜与频域（CLI，部分验收）

```powershell
python tools/parity_stack.py --suite advanced --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-advanced.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-advanced.json --candidate $Candidate > target/parity-advanced-checklist.json
```

也可单独运行 `--suite rl`、`clahe`、`rgradient` 或 `fft`；这些夹具全部包含在 `--suite all`，不会因失败而跳过。整数像素仍要求精确相等，浮点像素仍使用绝对容差 `1e-7`；FFT 另核对 `DFTTYPE`、`DFTORD` 与逐通道 `DFTNORM`。

高级滤镜历史专项为 **493/493 通过**（通用复合 FFT 补齐前）：RL 48/48、CLAHE 28/28、旋转梯度 20/20、FFT 384/384、错误路径 13/13，报告：`target/parity-advanced.json`。FFT 数值与规划历史专项为 **727/727 通过**（724 份产物及 3 项错误路径），报告：`target/parity-fft-closure.json`。181 组夹具覆盖复合/素数、缓冲、单轴和间接转置等路径，详情见 [DONE.md](DONE.md)。这些历史记录不代替下述新命令扩展后的当前二进制全量复验。

固定基线纯 Rust FFT 已完成规划标志、零阶复制/转置、两类间接变换、单轴归一化和原版算术内核收口，已删除 FFT 的 RustFFT 规划/执行后备。范围为固定 Siril 0.99.11 + FFTW 3.3.8 非 FMA SSE2/AVX、对齐交错复数 `f32`、二维 `FFTW_ESTIMATE=64` 及其派生规划，完整范围、可解性依据与 F1–F7 完成记录见 [DONE.md](DONE.md)。30 个原版复数布局夹具逐位核对输出与估计成本；CLI 不强制原版改选标量，不将 CLI 对照算作所有内核实测。内核生成器仍为 `tools/generate_fftw_codelets.py`、`generate_fftw_direct2.py`、`generate_fftw_scalar.py`、`generate_fftw_twiddles.py`、`generate_fftw_scalar_twiddles.py`；运行时不编译或链接 C 库，整数频谱按原版 15 位有效数字持久化 `DFTNORM`。固定 FFT 范围完成不代替其他平台、GUI 或全项目验收。

```powershell
python tools/parity_stack.py --suite fft --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-fft-closure.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-fft-closure.json --candidate $Candidate > target/parity-fft-closure-checklist.json
```

### 序列 MTF、数字显影与线性匹配

```powershell
python tools/parity_stack.py --suite tone --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-tone.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-tone.json --candidate $Candidate > target/parity-tone-checklist.json
```

也可分别运行 `--suite seqmtf`、`ddp`、`linear_match`，均纳入 `--suite all`。原版 CLI（包括 FIFO 模式）禁止 `ddp`，因此 DDP 数值对照使用同提交、未改动的原版 GUI，通过真实可访问命令框输入/激活，再与生产 Rust `Session` 交互接口比较。脚本禁止规则另由 CLI 错误用例验证，不把交互接口适配器算作产品 CLI。GUI oracle 需要 Linux/WSL 上的 Xvfb、D-Bus、python3-gi/Atspi 和 xdotool；拥有独立显示、会话总线与运行目录，记录原版二进制、实际 Glade 文件和适配器指纹，不修改原版标志或计算代码。

专项 **278 项验收：263 项直接一致、15 项用户批准的 RGB 修正，0 项未批准失败**。序列 MTF 100 项、DDP GUI 数值 60 项、线性匹配 114 项及 4 项错误/模式边界；直接一致产物均为 0 像素差，仍要求整数精确、浮点绝对容差 `1e-7`。RGB 修正只在每个输出通道与独立原版单色拟合一致、原版首通道一致、布局/元数据一致时通过批准差异检查；原版未初始化尾部导致的错误值不作为算法目标。

最终报告为 `target/parity-tone-final.json`，由相同二进制/比较器/夹具指纹的定向记录合并，保留组件报告来源；清单 `target/parity-tone-final-checklist.json` 为 263 项 `passed`、15 项 `approved_deviation`、其他套件 1292 项 `not_run`，退出码 0、`release_gate=false`。滤镜单元 55/55、解析单元 2/2、相关集成回归 82/82、CLI 构建及应用静态检查通过；不代替完整 GUI、格式或全项目验收。

### 序列统计

```powershell
python tools/parity_stack.py --suite seqstat --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-seqstat-final.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-seqstat-final.json --candidate $Candidate > target/parity-seqstat-final-checklist.json
```

28 组专项为 **140 项直接一致、3 项已批准修正、0 项失败**。覆盖适用的 8/16/32f 单色/RGB、普通 FITS/FITSEQ/SER、Bayer CFA 活动及备份缓存、旧版序列升级、BASIC/MAIN/忽略选项、重复导出与覆盖、空选帧、空值图及输出失败。报告与序列缓存逐字节核对，包含原版的六位有效数字缓存精度和浮点 `-nan`；不将格式差异或非有限值静默排除。

稀疏选帧按用户批准修复原版 `statistics.c` 的越界写入：原版按选中数量分配，却按原始帧位置索引。三类容器各独立核对五份报告和完整序列缓存，与原版全选结果逐帧投影完全一致，并保留原帧序号；不执行不安全的原版稀疏分支，不把投影验收冒充直接原版一致。清单须同时满足固定二进制指纹、全部六份产物、退出码和选帧索引约束才批准。

66 项定向 Rust 测试、CLI 构建及 Python 比较器语法检查通过。专项清单仍有其他套件 1570 项 `not_run`，`release_gate=false`；这些结果不代替全量发布门禁。

### 背景提取

```powershell
python tools/parity_stack.py --suite background --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-background-final.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-background-final.json --candidate $Candidate > target/parity-background-final-checklist.json
```

也可单独运行 `--suite subsky` 或 `--suite seqsubsky`，均纳入 `--suite all`。79 组中 **75 组直接一致、4 组用户批准的安全尺寸修正、0 组失败**。132 份图像/帧比较要求整数精确、浮点绝对容差 `1e-7`；实际浮点最大差 `1.49e-8`，元数据无差异。覆盖 1–4 阶、单色/RGB、8/16/32f 的适用容器组合、秩不足、采样不足、前缀、选帧、解析与错误边界。单图采样不足仍继续脚本；序列跳过失败帧，包含首帧失败与全部失败的 FITSEQ/SER 收尾。

序列抖动使用两端生产 CLI 的真实当前 Unix 秒种子（原版 `time(NULL)`，Rust 系统时钟），不关闭抖动、不替换时钟、不通过适配器冒充 CLI。每次处理用已有命令时间戳围住；两端起止必须落在相同一秒才比较像素。只有时钟跨秒的样本可以重新对齐，数值差异不重试、不放宽容差。

原版自动采样在宽度小于 20 时对零取模、高度小于 12 时发生无符号下溢；按用户批准，Rust 明确报错且不写输出、不改变输入，不执行原版危险分支。批准条件逐项绑定原版二进制指纹、输入尺寸、诊断、退出码和文件副作用。固定版本只提供多项式模型；背景 GUI 的采样编辑、显示及除法模式仍在 TODO。

86 项定向 Rust 测试、CLI 构建和 Python 比较器语法检查通过；共享序列处理的 `seqmtf` 专项另有 **102/102 通过**，报告为 `target/parity-background-seqmtf-regression.json`。背景清单中其他套件 1713 项 `not_run`，`release_gate=false`；这些专项不代替全量发布验收。

### 序列裁切与单图 WCS 裁切

```powershell
python tools/parity_stack.py --suite seqcrop --reference-wsl $Distro $ReferenceCli --candidate $Candidate > target/parity-seqcrop-final.json
python tools/parity_checklist.py $ReferenceSource --report target/parity-seqcrop-final.json --candidate $Candidate > target/parity-seqcrop-final-checklist.json
```

`--suite seqcrop` 已纳入 `all`。115 组专项为 **92 组直接一致、23 组用户批准的安全修正、0 组失败**；151 份裁切图像/帧均为 **0 像素差**。覆盖适用的 8/16/32f 单色/RGB、普通 FITS/FITSEQ/SER、CFA、稀疏选帧、前缀、覆盖、全幅/单像素/边缘/非对称区域、C 整数解析及溢出、错误优先级和连续裁切→MTF→叠加。命令使用序列名或 `.seq` 名；按固定原版拒绝把 `.ser` 文件名当作序列名。输出描述符在原版对应的发现/加载阶段创建，层数延迟初始化行为亦核对。

裁切产物要求整数精确、浮点绝对容差 `1e-7`、WCS 数值绝对容差 `1e-10`；显示截断浮点头沿用原版 TFLOAT 精度 `1e-7`。PC/CD、旋转与剪切矩阵、高赤纬、RA 跨零、旧式 CROTA、SIP 导出、缺 EQUINOX/CRPIX 与奇异矩阵均有对照，保留固定原版的 CRPIX 偏移及 TAN 输出行为；不冒充完整通用 WCS 实现。生产者身份分别验证，不将 Rust 伪装为原版品牌。

21 组越界修正按用户批准，在原版 C `int` 坐标转换后检查整个区域，明确失败且不写输出、不改变输入；不执行原版越界读分支。合法的 32 位回绕坐标仍须与原版一致。另 2 组稀疏 CD 修正按 FITS 规则将缺失交叉项视为零，与显式补零的独立原版输入逐帧对照，不执行原版读取未初始化 CD 内存的分支。批准条件绑定固定原版指纹、原始参数/头、归一化区域、诊断、退出码、全部帧及文件副作用。

74 组当前图像保留检查，分别在两端于 `seqcrop` 前后保存基线，要求同端布局、像素和完整解析头不变；仅将每次重新生成的 `DATE` 单独记录为保存时钟证据。跨端已有 `save` 的 WCS/截断值/来源生产者等规范化差异保存在 `preexisting_save_metadata_differences`，其余头及像素仍跨端核对；不将这些既有保存差异宣称为一致，通用 `save` 保持 TODO。单图 `crop` 调用者与全部裁切产物另行严格核对。

122 项定向 Rust 测试、CLI 构建与 Python 比较器语法检查通过；几何调用者 **16/16**、共享序列 `seqmtf` **102/102** 原版回归通过。报告分别为 `target/parity-seqcrop-geometry-regression.json`、`target/parity-seqcrop-seqmtf-regression.json`。专项清单仍有其他套件 1792 项 `not_run`，`release_gate=false`；不代替全项目发布验收。

### CLI 启动选项

`--suite cli` 的 13 项已纳入全量回归，12 项对照通过、1 项例外通过：

- `--version`／`-v` 与固定原版的版本输出和退出码一致。
- `-d` 后按目标目录查找相对脚本。两处同名时选中目标目录的脚本，FITS 产物逐像素一致。目标目录缺少脚本、只有启动目录存在时，Rust 不回退并报错退出 1；固定 WSL 原版在该夹具上退出 139，其缺文件分支使用未初始化的 `GError *`。已按用户批准记为例外：保留原版崩溃结果，且只在复验 Rust 报出指定诊断、退出 1、未运行启动目录同名脚本、未生成新文件时通过。
- `-i`／`--initfile` 在切换目录前读取配置。已验证 `FITS_type` 确实改变叠加 FITS 位深（16 位和默认 FLOAT32 均与原版匹配），`check_requires` 可改变脚本接受条件，缺失或无效配置可回退到隔离的默认配置。尚未移植的配置键不会生效；不生成或改写用户配置，不声称完整 libconfig 兼容。
- `--format`／`-f` 按原版布局列出当前支持的导入格式，共同项目一致；装入相机编解码 DLL 后，含 PIC、RAW 与 HEIF 的完整格式列表和退出行为均与固定版一致；未安装 DLL 时不列 RAW／HEIF。
- 最小 stdin 脚本在两端均正常结束；不代表 stdin 全部边界已验收。

### Windows 相机格式对照

使用 x64 UCRT MinGW-w64、CMake、mingw32-make 选配相机 DLL：

```powershell
python tools/camera-codecs/build.py --out target/camera-codecs --exe-dir target/debug --samples target/camera-fixtures
python tools/parity_stack.py --suite camera --camera-fixtures target/camera-fixtures --reference-wsl $Distro $ReferenceCli --candidate $Candidate
```

全量对照时传 `--camera-fixtures target/camera-fixtures`。构建脚本校验源码及样本哈希。DLL 只链接 LibRaw 0.20.2、libheif 1.11.0、libde265 1.0.11，不链接原版 Siril。Rust 仅从程序所在目录查找相应 ABI 的 DLL，报告绑定其哈希。未安装 DLL 的构建不报告这些能力。

Kodak KDC、Canon CR2 按默认 CFA 路径导入，libheif 多图项 HEIC 示例用原版的无界面 `convert` 主图路径；三个 FITS 整数像素和检查的元数据均一致。原版脚本 `load` 对该多图样本会试图打开 GTK 选择窗口，未计为通过。其他相机机型、RAW RGB 路径、非标准感光阵列、HEIF 内的 AV1、交互式多图选择等未完成验收。固定旧解码库仅用于当前兼容性测试，发布前另行审查支持范围、更新和许可证／对应源码分发。

### 实拍数据工作流

`tools/parity_real.py` 接收本地数据目录，不修改原始帧。目录须包含 `biases/`、`darks/`、`flats/`、`lights/`，每类至少两张匹配的 FITS。脚本取自固定 Git 提交，两端使用逐文件哈希校验的副本；报告记录数据出处、脚本哈希、二进制证据、产物与退出行为，不混入合成回归的计数。

```powershell
python tools/parity_real.py --candidate $Candidate --upstream $ReferenceSource --reference-wsl $Distro $ReferenceCli --dataset $RealOsc --source '拍摄来源与裁切说明' --script OSC_Preprocessing --out target/parity-real-osc.json
```

已使用 [Siril 教程](https://siril.org/tutorials/tuto-scripts/)公开的 Colmic ASI2600MC Pro 实拍数据做阶段检查：偏置和暗场各取前两帧，每帧在储存坐标 `x=2048,y=1024` 取 `256×192` 像素、不重采样；两份叠加母帧与原版逐像素一致。另已执行 4 个原样 OSC 脚本：Colmic M20 教程的 `Offsets_3s.zip`、`Darks_180s.zip`、`Flats_3s.zip`、`Brutes_180s.zip` 各取前两份 FITS；从文件储存坐标 `x=2324,y=1384` 提取同一块 `1600×1408` 区域，不重采样，让 Bayer 相位不变。两端均生成预期的 5 个产物，退出行为一致；但 **0/5 个最终产物通过像素对照**。校准、提取及首帧配准在容差内，差异首先出现在第二张配准后的光场，传递到所有最终结果。实拍单色及更广数据集仍待执行。

#### 实拍 M20 残差定位（三帧裁切）

三帧 M20 裁切的 `OSC_Preprocessing` 现已通过原版对照。12 个中间 FITS 和最终 `result.fit` 的最大绝对像素差全部为 0；所比元数据无差异，两端退出码均为 0。报告：`target/m20-analysis/m20-fringe-osc.json`。此结论仅适用于此次数据、脚本及运行配置，不覆盖其余实拍脚本。

两处修复分别通过独立实验定位：(1) PSF 拟合试探步溢出时，GSL 2.6 的缩放范数可能为 NaN；这一步被拒绝，但与有序的十倍残差增长采用不同的收缩系数。(2) RCD 遇到比双侧边界还窄的尾块时不写输出像素，但仍更新供后续块使用的方向缓冲区。仅撤销尾块对 `VH_Dir` 的更新，就能在第三帧红通道重现最后一个超差样本。单独改变原版线程配置（1 vs 20）仍会改变结果（见 `target/m20-analysis/rcd-thread-*/report.json`）；未批准任何新例外。

### Windows GUI 后台冒烟测试（不截图）

```powershell
python tools/parity_gui_hidden.py --candidate ./target/debug/siril-max.exe --out target/parity-gui-hidden.json
python tools/parity_gui_hidden.py --classic-ui --candidate ./target/debug/siril-max.exe --out target/parity-gui-hidden-classic.json
```

程序启动在独立的 Win32 桌面上。探针不切换桌面、不注入键鼠、不截屏；如果隔离桌面无法建立，不回退到当前桌面。已实测通过 5 个场景：空窗口启动、启动参数打开单张 FITS、普通 `.seq` 打开指定参考帧、独立 SER、通过 `.seq` 打开关联 SER。每项检查窗口标题和 `WM_CLOSE` 后退出码 `0`。报告记录布局模式、候选二进制和夹具哈希。这些是候选端冒烟证据：不验证画布是否正确绘制、快捷键或焦点行为，也不替代与固定版本原生 Windows 原版的比较。真实输入交互可放到独立 Windows VM 或测试机，不占用用户桌面。

### 可选的跨平台截图取证（非验收）

下列旧探针会在当前桌面创建候选窗口。如需保持使用中的桌面不受影响，使用上面的后台探针，不运行此命令。

```powershell
python tools/parity_gui_probe.py --candidate ./target/debug/siril-max.exe --reference-wsl $Distro $ReferenceGui $ReferenceCli --out target/gui-parity-probe
```

WSL 需要 `xvfb`、`xauth`、`xdotool`、`x11-apps`。原版已采集空窗口和打开同一 FITS 的截图；旧探针的 PrintWindow 路径未稳定取得有效的 GPUI 画面。后续用 Windows Graphics Capture 按测试窗口句柄成功取得 Siril Max 空窗口与打开同一合成 FITS 的截图；也取得已安装 Windows Siril 1.4.4 的空窗口，仅供诊断。固定版 WSL 对照显示：原版默认进入转换页，左侧画布较窄、右侧工作区较宽，单色开图显示单个 B&W 页签；候选默认进入控制台，画布较宽，仍显示 RGB 页签。修改前的截图和报告位于 `target/gui-window-comparison/`。随后按固定版 Glade 调整了默认转换页、左右分栏、页签、命令区和底栏；打开单色 FITS 后显示 B&W，画布按比例从左上绘制。LOGO 和工具栏 16 个 SVG 直接取自固定提交，见[素材声明](../crates/siril-max/assets/siril-09911/README.md)。修改后的截图位于 `target/gui-window-redesign/`。尚未核对原生 Windows 同版本的标题栏、主题图标，也未完成菜单、转换执行、命令输入和其他工具项的交互对照。两份报告均不计入 CLI 或原生 GUI 通过数。Windows GUI 仍需原生同平台基准与可用的交互桌面，核对默认值、焦点、启用状态、撤销、取消和错误。
