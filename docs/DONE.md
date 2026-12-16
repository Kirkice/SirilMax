# Siril Max 已完成功能清单（DONE）

**基准版本**：Siril **0.99.11**（提交 `5a77075076b8cc4265639d5c5d8f87508c9c20d9`）  
**状态说明**：本清单严格区分“已实现且通过固定原版对照验证”“仅局部实现（partial）”与“单元测试/冒烟验证”，**不将单一样例通过等同于全模块 1:1 完成**。完整缺口见 [TODO.md](TODO.md)，机器核对门禁见 [acceptance.json](acceptance.json) 与 [ACCEPTANCE.md](ACCEPTANCE.md)。

---

## 1. 自动化验证（历史全量与专项）

- **序列 MTF、DDP 与线性匹配专项**（`tools/parity_stack.py --suite tone`）：**278 项验收，263 项与原版直接一致、15 项用户批准的 RGB 修正、0 项未批准失败**。其中序列 MTF 100 项、DDP 原版 GUI 数值 60 项、线性匹配 114 项、错误/模式边界 4 项；所有直接一致产物均为 0 像素差。报告：`target/parity-tone-final.json`，清单：`target/parity-tone-final-checklist.json`。其他套件 1292 项未运行，`release_gate=false`，不代替全项目复验。
- **本专项 Rust 回归**：滤镜单元 55/55、数值解析单元 2/2、相关集成回归 82/82 通过；CLI 构建、`cargo check --locked --offline -p siril-max` 和四个对照脚本的语法检查通过。覆盖负号/正号/溢出参数、DDP 原版无操作边界、序列选帧/容器/覆盖输出、参考图转换和拟合失败保持原图。

- **FFT 历史专项**（`tools/parity_stack.py --suite fft`，上述新命令扩展前）：**727/727 项通过，0 项失败**，含 724 份图像产物和 3 项错误路径；全部纳入 `--suite all`，不放宽容差、不跳过频点。报告：`target/parity-fft-closure.json`。生成该报告时专项清单为 727 项 `passed`、其他套件 565 项 `not_run`，门禁退出码 0、`release_gate=false`；不能将此历史指纹报告作为此后二进制的全量复验。
- **高级滤镜与频域历史专项（通用复合 FFT 补齐前）**：**493/493 项通过，0 项失败**。RL 48/48、CLAHE 28/28、旋转梯度 20/20、FFT 384/384、参数及无图错误 13/13 通过，未登记新批准差异、未放宽容差。报告：`target/parity-advanced.json`；该历史报告不代表当前二进制已重新完成高级滤镜或全量验收。
- **FFT 定向 Rust 回归**：`cargo test --locked --offline -p siril-core --lib filters::fft::` 共 **28/28 通过**，`cargo test --locked --offline -p siril-core --test fft --test script` 共 **19/19 通过**；CLI 构建、`cargo check --locked --offline -p siril-max` 和对照脚本语法检查通过。含 30 个原版实际执行的复数布局夹具，逐位核对输出与原版估计成本；另以独立复数 DFT 验证外层批次、空/非空尾段及复用计划。
- **固定原版 CLI 历史全量复验（新增本轮高级滤镜夹具之前，`--suite all --upstream … --camera-fixtures …`）**：**634 项中 623 项通过、11 项经用户批准的差异、0 项失败、0 项 not_run**，当时 `tools/parity_checklist.py` 门禁 `gate_exit=0`、`release_gate=false`（剩余门禁项是尚未实现的命令/参数/GUI 动作，不是当时的对照失败）。
  - 11 项批准差异：`cli-relative-script-no-fallback`（原版 `GError *` 崩溃 exit 139）、6 项 `xtrans-uninitialized-homo-fringe`、2 项 `denoise-uint16-rgb/{bands,bands_full}`（原版未初始化 `applyRotation`）、`format-pgm`/`format-ppm`（原版 8-bit NetPBM 读未初始化缓冲区）、`stats-family/histo-byte8`（原版 GSL abort）。
  - 5 个随附英文脚本（含实拍 M20）与 3 个相机样本（KDC/CR2/HEIC）**全部参与并通过**，没有 `not_run`。
- **`.seq` 侧车文件**：移植 `check_seq()`/`buildseqfile()`/`writeseqfile()`（`src/io/sequence.c`、`src/io/seqfile.c`），`load_sequence()` 缺少描述符时的目录扫描回退已接入全部 `load_sequence` 调用点；描述符逐字节匹配原版（`L -1`、`I` 记录、`Writing sequence file …`/`Sequence found: …` 输出）。5 个随附脚本的 `register`/`stack` 依赖此行为。

- **固定原版 CLI 历史复验（单遍 X-Trans 移植并登记边带差异后）**：**391 项中 380 项通过、11 项经用户批准的差异、0 项失败**。新增 6 项为 X-Trans 去马赛克边带差异（`xtrans-uninitialized-homo-fringe`），详见 [XTRANS-PARITY.md](XTRANS-PARITY.md)。
  - 5 项批准差异：
    1. `compare/cli-relative-script-no-fallback/relative-script-no-fallback`：原版在 `-d` 目录缺相对脚本时因未初始化 `GError *` 崩溃（exit 139），Rust 明确报错退出 1、不回退执行、不写文件。
    2. `compare/format-pgm/imported`：原版 P5 读取在未设置 `naxes` 时可能跳过像素读脏内存，Rust 确定性按源光栅逐像素还原。
    3. `compare/format-ppm/imported`：同上（P6）。
    4. `compare/denoise-uint16-rgb/bands`：原版 CLI `process_fixbanding` 用 `malloc` 分配 `struct banding_data` 未初始化 `applyRotation` 导致踩中非零堆残留执行垂直旋转；Rust 固定水平方向，且校验器同时证明 Rust 输出与显式水平校正 0 像素差、原版输出与显式垂直校正 0 像素差。
    5. `compare/denoise-uint16-rgb/bands_full`：同上（同一未初始化 `applyRotation` 缺陷）。
- **实拍数据（Colmic M20 三帧无重采样裁切）**：**4/4 份原样英文 OSC 脚本全部通过**（`OSC_Preprocessing.ssf`、`OSC_Preprocessing_WithDrizzle.ssf`、`OSC_Extract_Ha.ssf`、`OSC_Extract_HaOIII.ssf`），60 个中间 FITS 全部 0 像素差，5 个最终 FITS 中 4 个 0 像素差、`WithDrizzle` 最大绝对差 `9.31e-10`（限值 `1e-7`）。
- **去马赛克专项**（`tools/parity_stack.py --suite demosaic`）：**38/38** 份输出通过固定原版对照，包括 `convert -debayer`、`preprocess -debayer` 及浮点 X-Trans AF 修复。整数样本精确相同，浮点最大绝对差 `2.98e-8`（限值 `1e-7`）。
- **历史工作区 Rust 测试（`cargo test --workspace --locked --offline`）**：当时 **82/82 全部通过**（含 2 项 GPUI 桌面点击/另存/撤销交互测试与 FITSEQ/SER/合成偏置/会话端到端测试）；本轮未复跑全工作区。
- **单张图桌面参数矩阵对照**：使用固定原版诊断构建显式传入 `fmedian` 迭代次数（2/3/10）与 `fixbanding` 的 `vertical`/`protect_highlights` 组合，覆盖 8/16/32f RGB 共 **21/21 项通过**（整数 0 差，浮点最大差 `5.96e-8`）。
- **Windows 独立桌面冒烟测试**：默认工作台与 `--classic-ui` 各通过 **5/5 项**启动/开图冒烟（含 Astropy `HorseHead.fits`、`.seq`、SER）。

---

## 2. 已实现的 CLI 启动参数（5/6 部分实现）

- [x] `-v` / `--version`：版本字符串与退出码对齐。
- [x] `-d` / `--directory`：切换工作目录并在目标目录优先查找相对脚本（缺失时不回退启动目录）。
- [x] `-s` / `--script`：执行 `.ssf` 脚本及 `-s -` 最小 stdin 脚本流。
- [x] `-i` / `--initfile`：切目录前解析部分 libconfig 键（已验证 `FITS_type`、`check_requires` 及缺省/损坏回退）。
- [x] `-f` / `--format`：按原版格式打印当前支持导入格式列表（装入可选相机 DLL 后与固定原版完全一致）。

---

## 3. 已实现的 CLI / 脚本命令（非完整验收）

> 以下按命令列出已验证路径，不以命令名或夹具数量推算全局完成率。原版非脚本命令另有 Rust 单元测试；子参数、边界或容器缺口仍见 [TODO.md](TODO.md)。

### 3.1 会话与基础 I/O（13 条）
- [x] `requires`：版本要求检查。
- [x] `cd`：切换当前工作目录。
- [x] `load`：加载单张图像（FITS/BMP/PNG/TIFF/JPEG/PGM/PPM/PIC 及可选 RAW/HEIF）。
- [x] `save`：保存单张未压缩主 HDU FITS（保留源位深、缩放与原始元数据卡片，联动 `setext`）。
- [x] `savebmp` / `savepng` / `savejpg` / `savetif` / `savetif8` / `savetif32` / `savepnm`：单张图像导出（`src/io/image_formats_internal.c` 与 `image_formats_libraries.c` 逐行移植，`crates/siril-core/src/export.rs`），已由 `save` 对照族 30/30 通过（4 类源 × 7 格式 + 日志 + 文件清单）。
- [x] `close`：关闭当前图像并清空选区。
- [x] `set16bits` / `set32bits`：切换输出 FITS 精度。
- [x] `setext`：切换默认 FITS 输出扩展名（`.fit`/`.fits`/`.fts`）。
- [x] `setcpu`：校验并设置会话线程上限。
- [x] `setmem`：校验并设置叠加内存占比（`[0.05, 4.0]`）。
- [x] `setref`：设置序列参考帧并确保其处于选中状态后写回 `.seq`。
- [x] `new`：新建空白 32-bit 浮点单色/RGB 图像（原版为非脚本交互命令，单元测试覆盖）。
- [x] `exit`：退出脚本会话。

### 3.2 转换、校准与通道提取
- [x] `convert`：自然排序批量转换为编号普通 FITS 序列、单文件 FITSEQ 容器（`-fitseq`）与 8/16 位 SER 容器（`-ser`）；支持 `-debayer`（默认 Bayer RCD）、`-start=`、`-out=`、默认基名。
- [x] `preprocess`：支持普通 FITS、FITSEQ 与 SER 序列的偏置/暗场/平场校准（支持 `-bias=` 含合成偏置表达式 `-bias==<const>` / `-bias==<k>*$OFFSET`、`-dark=` 含默认 `median + 3σ` 热像素修复及 `-opt` 暗场优化缩放系数 `k0`、`-flat=`、`-cfa`、`-equalize_cfa`、`-debayer` 默认 Bayer RCD、`-flip`、`-fitseq` 输出容器、`-prefix=`）。
- [x] `convertraw basename [-debayer] [-fitseq] [-ser] [-start=index] [-out=]`：RAW 专用过滤和容器写入，包含无 RAW 与解码失败清理测试；更多真实机型仍在格式验收范围。
- [x] `seqextract_Ha`：普通 FITS CFA 序列 Ha 提取（支持 `-prefix=`）。
- [x] `seqextract_HaOIII`：普通 FITS CFA 序列 Ha/OIII 双通道提取。

#### 已对照的去马赛克与传感器校准路径

- [x] Bilinear、VNG、AHD、DCB、HPHD、IGV、LMMSE 与 RCD：两条 CLI 路径分别与固定原版对照 48×48 RGGB TOP-DOWN 的 16 位与 32 位输入；记录 FITS 布局、像素及 CFA 元数据。
- [x] DCB 208×204 多分块 16 位接缝；RCD 手动 BGGR、X 偏移、BOTTOM-UP 的 16 位组合（禁用头部模式）。
- [x] `XTRANS`：单遍 Markesteijn 已接入 `convert` / `preprocess`；6 项原版对照的布局、元数据、0–7 px 与 ≥11 px 像素精确一致，8–10 px 原版未初始化 `homo` 边带差异经用户批准为 `approved_deviation`，见 [XTRANS-PARITY.md](XTRANS-PARITY.md)。
- [x] `fix_xtrans` 及 `preprocess -fix_xtrans` 的浮点主暗场和自定义 AF/取样区；该校正不等同于 X-Trans 去马赛克。
- [x] 从 `debayer-settings` 解析 `debayer_algo`、`bayer_pattern`、`use_bayer_header`、`roworder_top_down`、`x_bayer_offset`、`y_bayer_offset`，从 `prepro-settings` 解析 `xtrans_af`、`xtrans_sample`。覆盖范围不含完整 GUI 设置持久化。

上述通过项固定为单工作线程，不以此证明多线程一致性。算法来源见各模块与 [DCB 许可声明](DCB-NOTICE.txt)、[SLEEF 许可](LICENSE-BSL-1.0.txt)。

### 3.3 配准与叠加（2 条）
- [x] `register`：
  - 全局星点配准（PSF 6 参数高斯拟合，直接列主元 QR + Levenberg-Marquardt 求解，对齐 GSL 2.6 与 glibc `exp`/`hypot` 舍入；三角形星点匹配与 RANSAC + 单应性/仿射/平移拟合；支持 `-norot` 含 `-norot -drizzle` 延迟 2× 升采样标记 `U 2.00`、`-transf=shift|affine|homography`、`-minpairs=`、`-layer=`、`-prefix=`、`-drizzle` 2× 重采样输出，支持普通 FITS、FITSEQ 与 SER 序列）。
- [x] `stack`：
  - 方法：`sum`、`mean`/`rej`、`med`/`median`、`min`、`max`。
  - 7 种像素拒绝：`p`/`percentile`、`s`/`sigma`、`a`/`mad`、`m`/`median`、`w`/`winsorized`、`l`/`linear`、`g`/`generalized` (GESDT)。
  - 4 种归一化：`-norm=add|mul|addscale|mulscale` 与 `-nonorm`。
  - 筛选与加权：`-filter-fwhm=`、`-filter-wfwhm=`、`-filter-round=`/`-filter-roundness=`、`-filter-qual=`/`-filter-quality=`、`-filter-incl`/`-filter-included`、`-weighted`（背景噪声加权）。
  - 容器与输入：支持普通 FITS、FITSEQ 与 SER 输入序列；支持非归一化浮点 FITS 原始值直接叠加；支持读取 `.seq` 中的 `U <scale>` 在叠加前执行 2× 最近邻升采样（`-norot -drizzle`）。
  - 输出控制：`-output_norm`、`-out=`、`.seq` 统计缓存回写、曝光时间与 `DATE-OBS`/`EXPSTART`/`EXPEND` 聚合。

### 3.4 几何、像素、拉伸、算术、通道拆分与滤镜
- [x] `boxselect`：设置或清除当前会话选区，并与 `crop`/`fill`/`fill2` 联动（原版为非脚本交互命令，单元测试覆盖）。
- [x] `crop`：单图显式坐标/当前选区裁切，支持固定原版 TAN WCS 的 CRPIX 偏移、中心 RA/Dec 更新及 CD→PC/CDELT 输出；支持非归一化浮点，单图 CLI 保存的显示截断值状态已对齐。扩展 HDU 与 GUI 撤销栈仍见 TODO。
- [x] `seqcrop sequencename x y width height [-prefix=]`：支持普通 FITS、FITSEQ、SER、稀疏选帧、默认/自定义前缀、覆盖及连续裁切→MTF→叠加；普通 FITS 保留原编号，容器紧凑写入选中帧，保持当前图像与选区。115 组专项中 92 组直接一致、23 组按用户批准安全处理原版越界及未初始化 CD 项；151 份裁切图像/帧均为 0 像素差。122 项定向 Rust 测试、CLI 构建、几何 16 项和 `seqmtf` 102 项原版回归通过。报告：`target/parity-seqcrop-final.json`；当前图像按同端保存前后完整状态核对，通用 `save` 的既有头信息规范化差异保留在 TODO。
- [x] `mirrorx` / `mirrory` / `rotatePi`：普通无 WCS FITS 水平翻转、垂直翻转、180° 旋转。
- [x] `offset`：像素整体偏移。
- [x] `nozero`：零值替换。
- [x] `fill`：全图或指定区域常量填充。
- [x] `fill2`：带区域对称反射的常量填充（原版对照 8/16/32f 0 像素差）。
- [x] `neg`：负片反转（原版对照 8/16/32f 0 像素差）。
- [x] `log`：对数拉伸 LUT/浮点路径（原版对照 8/16 位 0 差，32f 最大差 `5.96e-8`）。
- [x] `asinh`：反双曲正弦拉伸（原版对照 8/16/32f 0 像素差）。
- [x] `mtf`：中调传输函数拉伸（原版对照 8/16/32f 0 像素差）。
- [x] `seqmtf`：按原版对已选帧批量应用 MTF，普通 FITS 保留文件编号，FITSEQ/SER 连续写入选中帧；支持默认/自定义前缀及派生序列继续变换和叠加，CLI 保留原当前图像。8/16/32f、单色/RGB、三类容器共 100 项产物对照 0 像素差；空前缀与无选中帧按原版失败。
- [x] `ddp`：数字显影完整计算链，保留整数先模糊后转浮点、背景级别、非正分母替换、除法截断及最后系数缩放。60 项原版 GUI 对照 0 像素差，包含 8/16/32f、单色/RGB、零/最大级别、零/负系数及原版无操作边界。保持原版脚本禁用规则；数值证据来自原版真实 GUI 命令框与 Rust 生产 `Session` 交互接口，不冒充 CLI DDP 执行，GUI 对话框仍见 TODO。
- [x] `linear_match`：按参考图阈值选样，逐通道拟合与应用，包含混合位深、浮点参考转换、整数舍入/饱和、空样本/常量目标及尺寸不符保持原图。114 项验收中 99 项与原版直接一致；15 项按用户批准修复原版 RGB 累计计数读取未初始化尾部的问题。修正后的每个通道均与独立原版单色拟合逐值一致，原版首通道也保持一致；不放宽数值阈值、不忽略像素。
- [x] `subsky degree`：完整实现原版 1–4 阶多项式背景提取，包含亮度采样、MAD 阈值筛选、25×25 边界补零窗口、RGB 各通道中值、GSL 加权 SVD 拟合及减法保均值；生产运行时为纯 Rust。CLI 按原版不加抖动，采样不足时记录错误、保留图像并继续脚本。
- [x] `seqsubsky sequencename degree [-prefix=]`：支持普通 FITS、FITSEQ、SER、选中帧、默认/自定义前缀、原版实时时钟抖动、失败帧跳过及当前图像保留；正确处理首帧失败后的 FITSEQ 主 HDU，以及全部失败时 FITSEQ/SER 的不同收尾。背景专项 79 组中 75 组直接一致、4 组按用户批准安全拒绝原版异常尺寸；132 份图像/帧对照中整数全部精确，浮点最大绝对差 `1.49e-8`，元数据无差异。86 项定向 Rust 测试、CLI 构建及既有 `seqmtf` 102 项回归通过。报告：`target/parity-background-final.json`；GUI 对话框仍见 TODO。
- [x] `threshlo` / `threshhi` / `thresh`：下限、上限及上下限阈值裁剪（原版对照 8/16/32f 0 像素差）。
- [x] `fmul`：标量乘法（含整数转浮点 `INV_UCHAR_MAX_SINGLE`/`INV_USHRT_MAX_SINGLE` 对齐，原版对照 0 像素差）。
- [x] `iadd` / `isub` / `imul` / `idiv` / `fdiv`：双图算术与带缩放因子除法（含 `set32bits` 浮点路径与 `set16bits` 16 位路径，原版对照 0 像素差）。
- [x] `addmax`：逐像素取最大值合成（原版为非脚本交互命令，单元测试覆盖）。
- [x] `split`：RGB 拆分为三张单色 FITS 并保存（原版对照 0 像素差）。
- [x] `fmedian`：中值滤波（奇数核 3–15、调制系数；核心 API 亦支持 1–10 次交替缓冲迭代）。
- [x] `rmgreen`：SCNR 去绿噪声（4 种模式、RGB↔Lab 亮度保持）。
- [x] `fixbanding`：水平/垂直条带校正（高光保护与非高光保护双路径，CLI 固定水平+高光保护）。
- [x] `gauss`：高斯模糊。逐位复刻 OpenCV 4.5.1 `GaussianBlur`：16 位走定点 `hlineSmoothONa_yzy_a`/`vlineSmoothONa_yzy_a`（`_mm256_add_epi16` 环绕配对、4 个相位、`ufixedpoint32` 累加），float 走 `RowVec_32f`/`SymmColumnVec_32f`（FMA 累加 + `S[k]+S[-k]` 先配对），核系数由 `getGaussianKernelFixedPoint_ED` 的误差反馈算法生成。原版对照 mono16/RGB16/float32 × `gauss 0.8/1.0/2.5` 共 18 项 **0 像素差**。
- [x] `unsharp`：反锐化掩模。`cvUnsharpFilter` 先 `GaussianBlur` 再 `in*(1+amount) + out*(-amount)`；CV_32F 该表达式绑定到 `addWeighted` 的 `add_weighted_loop_d`，实际是把两个操作数升为 double 算 `fma(src, 1+amount, fma(blur, -amount, 0))` 再降回 float（double-FMA 与 float-FMA 相差 1 ulp，必须照抄）。原版对照 `unsharp 1.0 0.5`、`2.0 -0.7`、`3.0 1.2` 全 0 差，整个 `gauss` 家族 20/20 通过。
- [x] `satu`：饱和度增强（`enhance_saturation`，HSL 色彩空间、背景级别取绿通道），原版对照 11/11 全通过。
- [x] `wavelet` / `wrecons`：小波分解与重建（含小波平面文件 440 字节 LE 头 + `plans*lines*columns` 个 `f32` 的字节布局），原版对照 16/16 全通过。
- [x] `rl`：按 `deconv.c` / `deconvolution.cc` 移植亮度反卷积、自动对比度与裁剪掩模、Gaussian PSF、分块重叠、角落半径增强和提前停止，RGB 按亮度比例重建。48 项固定原版产物对照通过，覆盖 sigma 0.4/0.8/1.15/1.2/2、角落增强 ±0.5、1/3/8 次迭代、8/16/32f 和非整除尺寸；保留 BYTE 输出位深。拒绝原版分块逻辑会越界的小图，不视为已批准的兼容性差异。
- [x] `clahe`：按 OpenCV 4.5.1 移植网格分块、reflect101 补边、限幅与余量重分配、LUT 双线性插值；RGB 使用 Lab 亮度及固定转换表。28 项固定原版产物对照通过，覆盖 8/16/32f、非整除尺寸、网格大于图像和 RGB 路径。
- [x] `rgradient`：显示坐标、径向/角向偏移、最近邻取样、单次镜面反射及原版标量三角函数路径。20 项固定原版产物对照通过，覆盖径向、角向、组合变换和超出图幅的中心；超出单次反射可达范围时安全报错。

`fftd` / `ffti` **固定原版 CLI 数值与规划范围已完成**（不代替 GUI、其他平台或全项目验收）：

- [x] 正逆 CLI、逐通道归一化、CENTERED/REGULAR 顺序、奇数矩形尺寸及 `DFTTYPE`/`DFTORD`/`DFTNORM`；源观测/WCS 元数据按原版不复制。
- [x] 复合尺寸 FFT：保留原版步长、批量、原地/非原地、内部转置、缓冲和 ESTIMATE 剪枝规则，不以另一种更低成本图替换运算顺序；覆盖 32×24、48×40、96×80、63×45、77×35。
- [x] 大素数 FFT：纯 Rust Bluestein/Rader，覆盖 173、179、193、257、337 的行/列、173×173 双素数轴、346×12 与 12×386 复合步长，以及 173/193 的零图和常量图；包含 16 位/32f 单色、RGB 和逆变换。
- [x] 整数频谱保存/重载：`DFTNORM` 按原版 CFITSIO 的 15 位有效数字持久化，保留精确的内存系数，修正重读后在半整数附近发生的 1 灰阶重建差异，并加入回归用例。
- [x] 通用大基数复合 FFT：纯 Rust 通用 DIT/DIF，覆盖 17×19、19×23、31×37、17²、193×197 的行列、单色/RGB 与 16 位/32f 路径；保留原版逐级放宽规划限制、输入保留及原地/非原地语义。
- [x] 通用缓冲 FFT：覆盖实际使用该路径的 68644×2、2×68644 和 266256×1；缓冲在规划时分配并复用。数学回归验证全部 4/8/16/32/64 批大小、正逆方向及重复处理不同通道，另有双精度旋转舍入、有符号零和步长间隙回归。
- [x] 标量 FFT 旋转因子：全部 31 个 T1/T2/Q1 内核纯 Rust 移植并接入规划，保留原版就地运算顺序、T2 稀疏旋转因子、Q1 方阵转置和逆向实虚交换。独立复数 DFT 逐个验证正逆方向，另测奇数步长、缓冲尾块、方阵就地变换及步长间隙。

181 组夹具的 724 份频谱/相位/显示/重建产物全部通过严格对照，另有 3 项错误路径。整数逐值精确相等，浮点绝对容差仍为 `1e-7`，不排除低幅值频点。覆盖基础、复合、素数、奇数/奇次幂、零图/常量图、1×1 和双向单轴，以及 191×191、192×191、382×191、383×191 间接转置方块/尾段和 323×23 规划标志边界。CLI 夹具不强制原版改选标量，不据此宣称 31 个标量内核均由 CLI 实际选中；逐内核执行证据来自独立复数 DFT 单元回归。其余回归继续覆盖有符号零、象限、非有限数、极端比例和长度溢出。

FFTW 3.3.8 的 n1/n2、标量 n1、SIMD T1/T1u/T2/T3/Q1 和标量 T1/T2/Q1 内核分别由 `tools/generate_fftw_codelets.py`、`generate_fftw_direct2.py`、`generate_fftw_scalar.py`、`generate_fftw_twiddles.py`、`generate_fftw_scalar_twiddles.py` 生成。19 个标量直变换、31 个标量旋转因子、40 个 SIMD n1、22 个 SIMD n2、94 个 SIMD 旋转因子已核对；通用旋转因子、缓冲及以下规划按固定原版移植。FFT 运行时不编译或链接 C 库，也不再使用 RustFFT 规划/执行后备；这不表示项目其他模块已移除该依赖。

**FFT 固定基线收口（F1–F7，已从 TODO 移入）**

范围：Siril 0.99.11（`5a770750`）、FFTW 3.3.8 非 FMA SSE2/AVX、对齐交错复数 `f32`、二维正逆变换及 `FFTW_ESTIMATE=64` 的派生规划。不扩展到其他 ISA/FMA/精度、分离数组、任意 guru/负步长、三维以上、MEASURE/PATIENT/wisdom 或线程规划。

- [x] **F1 规划标志**：分离向量拆分与递归限制，补齐通用缓冲/间接操作限制、继承下界和原始下界阶段；保持原版候选顺序、严格择优、剪枝与成本合成。禁止通用缓冲不误禁码核专用缓冲。
- [x] **F2 零阶复制与转置**：补齐同布局空操作、非原地复制、方阵/矩形转置与未变化外层维度；保留浮点位模式和实虚顺序，使用原版各子计划成本而非统一 `4N+1`。
- [x] **F3 普通间接变换**：补齐复制前/后变换、步长下降、输入保留和子规划缓冲限制。原版实际选择的 2 点×384、3 点×257 等复数布局夹具覆盖正逆、对齐/偏移；这是原生 FFTW 定向证据，不冒充 CLI 路径实测。
- [x] **F4 间接转置变换**：补齐选维、对齐标记、方块与尾段、转置/变换子计划及成本。191 点列变换由原版 CLI 实际选中；两块、空/非空尾段通过 CLI 对照，额外外层批次与计划复用通过独立 DFT 回归。
- [x] **F5 入口归一化**：正常二维按原版行列分解；`1×N` / `N×1` 使用一次非原地一维变换；`1×1` 使用零阶复制；内部零计数尾段为空操作，不扩展零尺寸图像支持。
- [x] **F6 移除未对齐后备**：删除 FFT 的 RustFFT 规划/暂存/执行后备及过时的叶子路径；有效正尺寸图像只使用上述固定基线规划，不用不同算法掩盖规划缺失。
- [x] **F7 固定基线验收**：28 项 FFT 单元回归、19 项 FFT/脚本调用者回归、727 项原版 CLI 对照通过，保持整数精确、浮点绝对容差 `1e-7` 和全频点比较；机器清单、专项报告与本完成记录已更新。

范围内不需要新增 rank-1 实数 FFT 后备：原版正常放宽阶段的非原地一维问题可用已有直接/素数/Bluestein、合数分解及向量循环求解；就地列变换可用通用缓冲归约到同类问题。派生子规划保留实数 FFT 后备禁用下界，因此不依赖最终阶段放开该后备；零阶实数复制适配已包含在 F2。这是固定入口的源码可解性依据，不是对全部 FFTW API 或无限输入逐一实测的声明。

### 3.5 通道拆分、提取与合成

- [x] `split_cfa`：单张 CFA 拆分为四个子通道。
- [x] `seqsplit_cfa`：序列 CFA 拆分。
- [x] `extract`：小波平面提取为独立 FITS。
- [x] `extract_Ha`：单张 CFA 提取 Ha。
- [x] `extract_Green`：单张 CFA 提取绿通道。
- [x] `extract_HaOIII`：单张 CFA 提取 Ha 与 OIII。
- [x] `seqextract_Green`：序列 CFA 提取绿通道。
- [x] `grey_flat`：CFA 平场灰度均衡化。

### 3.6 统计、星表与基础会话控制

- [x] `histo`：通道直方图计算与导出；8 位原版 GSL 异常按已批准差异验收，见上方验证说明。
- [x] `bg`：计算当前图背景。
- [x] `bgnoise`：背景噪声估计。
- [x] `stat`：通道统计。
- [x] `seqstat sequencename output [main]`：按原版导出制表符分隔统计（文件名不自动加扩展名），支持 BASIC/MAIN、各通道、已选帧、整数归一化与统计缓存回写；普通 FITS、FITSEQ、SER 及 Bayer CFA、旧版序列升级均已对照。保留原版缓存命中/失效、浮点 `-nan`、空选帧与统计失败的空报告行为；当前图像不变，选区按原版清空。28 组专项共 140 项直接一致、3 项用户批准的稀疏选帧修正：修复原版越界索引，保留原帧序号，并逐项与原版全选结果投影核对。报告：`target/parity-seqstat-final.json`；未代替全项目验收。
- [x] `entropy`：图像熵计算。
- [x] `cdg`：当前图或选区质心。
- [x] `setfindstar sigma roundness`：参数持久化到会话并作用于检测及配准；边界 `sigma >= 0.05`、`0 <= roundness <= 0.9` 有测试。整套星点检测仍未宣称 1:1。
- [x] `clearstar`：清空会话星表。
- [x] `clear` / `ls` / `help` 的基本交互入口：已接入；详尽输出与平台边界仍在 TODO，不视为完整验收。


---

## 4. 已实现的文件格式与序列容器

- [x] **FITS 读取与基础写入**：未压缩主 HDU（UINT8 / UINT16 / INT16 / FLOAT32），关键元数据与 `BSCALE`/`BZERO` 缩放。
- [x] **常见光栅图像读取（仅导入）**：BMP、PNG、TIFF、JPEG（`libjpeg-turbo-rs` 准确整数 IDCT + 高质量色度上采样，5 种夹具 0 差）、Netpbm（P5/P6 二进制 PGM/PPM）、IRIS PIC（有符号单色/RGB）。
- [x] **可选 Windows 相机解码 DLL（`siril-camera-codecs-v1.dll`，仅导入）**：独立编译链接 LibRaw 0.20.2、libheif 1.11.0、libde265 1.0.11；已验证 Kodak KDC、Canon CR2（CFA 路径）及 HEIC 主图 `convert` 路径。
- [x] **普通 FITS 序列（`.seq`）**：解析、参考帧定位、逐帧读取、DFT/星点位移与质量/FWHM/圆度统计回写。
- [x] **SER 序列（仅读取）**：8/16 位单色、CFA、RGB、BGR 帧读取与叠加；支持独立 `.ser` 与关联 `.seq` 浏览。

---

## 5. 已实现的桌面 GUI（GPUI）

- [x] **双布局架构**：
  - 默认以图像为主的工作台（`crates/siril-max/src/desktop/workbench.rs`）：深色调色板、内置 Geist / JetBrains Mono 字体、自定义圆角线框 SVG 图标、顶部工作流工具栏、可按需展开/收起的侧边 Dock 与底部控制台（`Ctrl+J` / `Esc`）。
  - 经典对照布局（`--classic-ui`，`crates/siril-max/src/desktop.rs`）：保留原版标签页结构与固定版 SVG 图标。
- [x] **图像视图与导航**：打开图像/序列（`Ctrl+O`）、另存为 FITS（`Ctrl+Shift+S`）、关闭（`Ctrl+W`）、Fit / `1:1` 缩放、RGB/R/G/B 通道切换、Min/Max 与 Header 截断切换、序列帧步进（方向键左右）、运行中任务停止（`Stop`）。
- [x] **已接入的功能面板**：
  - `Convert`：多文件添加/移除、目标选择、转换为普通 FITS 序列与取消清理。
  - `Sequence`：序列信息展示与帧浏览。
  - `Calibrate`：选择 Master Bias/Dark/Flat、清除并执行单张/序列预处理。
  - `Align`：选区 DFT 与全局星点配准（平移/仿射/单应性、仅平移、Drizzle 选项）。
  - `Stack`：方法、拒绝、归一化、加权、16-bit 强制输出及帧筛选设置。
  - `Denoise`：Median（核大小 3–15、迭代 1–10、调制 1% 步进）、SCNR（4 模式、亮度保持、强度）、Banding（强度、Sigma、高光保护开关、水平/垂直方向）、`Apply`、`Undo last filter`（单步撤销）。
  - `Plot`：基础统计数据展示。
- [x] **GPUI 自动化交互测试**：默认工作台与 `--classic-ui` 均通过模拟点击 `Open → Denoise → Median → Apply → Save As → Undo → Save As` 磁盘像素逐通道比对。

---

## 5.1 已实现的光栅导出（逐字节/逐样本对照）

- [x] **BMP**：24 位 BGR、单色复制三通道、`padsize` 填充字节为字面 `'0'`；上游把 `datasize` 写进水平分辨率槽、图像大小留 0 的怪癖也照抄（`byte diff = 0`）。
- [x] **PNG**：8 位截断、16 位大端（由编码器完成 `png_set_swap` 等价交换），`I;16` / `RGB` 模式与上游一致。
- [x] **JPEG**：`libjpeg-turbo-rs` 压缩，色彩 4:2:0 / 单色 4:4:4，质量参数解析（缺省 100、越界回退 100、多余参数报错）与上游相同。
- [x] **TIFF**：8/16/32 位、`MINISBLACK`/`RGB`、`SampleFormat` 整数/浮点、16 位与 32 位整型的归一化规则；`libtiff` 的 IFD 布局不同，因此对照解码后的样本与标签（含 `BitsPerSample` 单值内联）。
- [x] **NetPBM**：`P5`/`P6`、`# CREATOR : SIRIL` 注释、16 位大端、行序翻转；`savepnm` 依通道数追加 `.pgm`/`.ppm` 并原样记录到日志。

---

## 6. 已通过对照的随附脚本（5/5，合成与实拍）

- [x] `Mono_Preprocessing.ssf`（合成夹具 10 个中间 FITS + 最终 `result.fit` 0 差）。
- [x] `OSC_Preprocessing.ssf`（合成夹具 + 实拍 M20 12 个中间 FITS + 最终 `result.fit` 0 差）。
- [x] `OSC_Preprocessing_WithDrizzle.ssf`（合成夹具 + 实拍 M20 全部通过）。
- [x] `OSC_Extract_Ha.ssf`（合成夹具 9 个中间 FITS + `Ha_result.fit` 0 差）。
- [x] `OSC_Extract_HaOIII.ssf`（合成夹具 11 个中间 FITS + 双通道最终结果 0 差，双方均在第 79 行 `load OIII_result` 报错退出 1）。

以上 5 个脚本在 `--suite shipped` 中原样执行，最终 16/16 项产物对比全部通过（此前因 CFA 提取命令不写 `.seq` 侧车而在 `register` 处提前失败，现已由 `check_seq` 移植修复）。

## 7. 坏点修复族与序列管理（定向验收）

### 7.1 单张与序列坏点修复

- [x] `find_hot filename cold_sigma hot_sigma`：读取当前单色图，输出 `filename.lst`，不将 filename 当输入暗场。
- [x] `find_cosme cold_sigma hot_sigma`：局部自动检测修复，逐通道处理。
- [x] `find_cosme_cfa cold_sigma hot_sigma`：同 CFA 相位邻域检测修复。
- [x] `cosme [filename].lst`：原生 P/L/C 格式、显示坐标翻转、点/行/列修复。
- [x] `cosme_cfa [filename].lst`：原生列表 CFA 修复。
- [x] `seqfind_cosme sequencename cold_sigma hot_sigma [-prefix=]`：仅处理选中帧，默认 `cc_`。
- [x] `seqfind_cosme_cfa sequencename cold_sigma hot_sigma [-prefix=]`：CFA 序列自动修复。
- [x] `seqcosme sequencename filename [-prefix=]`：默认 `cosme_`，保留普通序列原帧号，输出描述符。
- [x] `seqcosme_cfa sequencename filename [-prefix=]`：CFA 序列列表修复；FITS/FITSEQ/SER 路径有定向回归。

13 项算法测试覆盖冷热像素、RGB 隔离、CFA、边缘、P/L/C 列表及非法坐标。失败清理不删除源文件或已有输出。

### 7.2 序列管理

- [x] `link basename [-start=index] [-out=]`：实体符号链接及原版允许的复制回退，自然排序与源文件保护有测试。
- [x] `merge sequence1 sequence2 [sequence3 ...] output_sequence`：同格式 FITS/FITSEQ/SER 拼接，包含排除帧；普通 FITS 产物从 1 编号。
- [x] `select from to` / `unselect from to`：交互 `load *.seq` 后按帧索引操作并保存；取消参考帧同时清除参考标记。原版不允许在脚本中使用。
- [x] `stackall [type] [rejection] ...`：目录发现、逐序列叠加与失败后继续。

### 7.3 验证范围

旧的伪 5×5 坏点冒烟夹具已换成真实二维 FITS，并核对保存后的像素与源文件未变。

- 定向 Rust 回归：`cargo test --locked --offline -p siril-core --test script --test cosmetic --test sequence_commands --test conversion_commands --test conversion --test registration`，**49/49 通过**；桌面 `cargo check --locked --offline -p siril-max` 与 CLI 构建通过。不是本次全工作区测试总数。
- 固定原版：`tools/parity_stack.py --suite cosmetic` **38/38**、`--suite sequence` **14/14** 通过（WSL SirilOracleBullseye `/opt/siril-oracle/bin/siril-cli`）。整数逐像素、浮点按既有 `1e-7` 容差；坏点列表按字节比较。两套用例已挂入 `parity_checklist.py`，报告分别为 `target/parity-cosmetic.json` 和 `target/parity-sequence-commands.json`。
- 以上不代表 GUI、全部机型/参数或整体发布门禁完成。X-Trans 整数路径、PSF、几何/WCS 与 GUI 等剩余缺口继续保留在 [TODO.md](TODO.md)。

