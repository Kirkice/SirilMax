# Siril Max 已完成功能清单（DONE）

**基准版本**：Siril **0.99.11**（提交 `5a77075076b8cc4265639d5c5d8f87508c9c20d9`）  
**状态说明**：本清单严格区分“已实现且通过固定原版对照验证”“仅局部实现（partial）”与“单元测试/冒烟验证”，**不将单一样例通过等同于全模块 1:1 完成**。完整缺口见 [TODO.md](TODO.md)，机器核对门禁见 [acceptance.json](acceptance.json) 与 [ACCEPTANCE.md](ACCEPTANCE.md)。

---

## 1. 当前自动化验证汇总

- **固定原版 CLI 全量复验（`--suite all --upstream … --camera-fixtures …`）**：**634 项中 623 项通过、11 项经用户批准的差异、0 项失败、0 项 not_run**，`tools/parity_checklist.py` 门禁 `gate_exit=0`、`release_gate=false`（剩余门禁项是尚未实现的命令/参数/GUI 动作，不是对照失败）。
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
- **工作区 Rust 测试（`cargo test --workspace --locked --offline`）**：**82/82 全部通过**（含 2 项 GPUI 桌面点击/另存/撤销交互测试与新增 FITSEQ/SER/合成偏置/会话端到端测试）。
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

## 3. 已实现的 CLI / 脚本命令（47/118，非完整验收）

> 其中 48 条有通过的固定原版 CLI 夹具，其余 5 条（`addmax`、`boxselect`、`new`、`setmem`、`setref`）另有 Rust 单元测试；`setext` 已并入 CLI 导出族对照。子参数、边界或容器缺口仍见 [TODO.md](TODO.md)。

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
- [x] `seqextract_Ha`：普通 FITS CFA 序列 Ha 提取（支持 `-prefix=`）。
- [x] `seqextract_HaOIII`：普通 FITS CFA 序列 Ha/OIII 双通道提取。

#### 已对照的去马赛克与传感器校准路径

- [x] Bilinear、VNG、AHD、DCB、HPHD、IGV、LMMSE 与 RCD：两条 CLI 路径分别与固定原版对照 48×48 RGGB TOP-DOWN 的 16 位与 32 位输入；记录 FITS 布局、像素及 CFA 元数据。
- [x] DCB 208×204 多分块 16 位接缝；RCD 手动 BGGR、X 偏移、BOTTOM-UP 的 16 位组合（禁用头部模式）。
- [x] `fix_xtrans` 及 `preprocess -fix_xtrans` 的浮点主暗场和自定义 AF/取样区；该校正不等同于 X-Trans 去马赛克。
- [x] 从 `debayer-settings` 解析 `debayer_algo`、`bayer_pattern`、`use_bayer_header`、`roworder_top_down`、`x_bayer_offset`、`y_bayer_offset`，从 `prepro-settings` 解析 `xtrans_af`、`xtrans_sample`。覆盖范围不含完整 GUI 设置持久化。

上述通过项固定为单工作线程，不以此证明多线程一致性。X-Trans 去马赛克（单遍 Markesteijn）已接入并完成 6 项固定版对照（布局、元数据、0–7 px 与 ≥11 px 像素精确一致，8–10 px 原版未初始化 `homo` 边带差异经用户批准为 `approved_deviation`，见 [XTRANS-PARITY.md](XTRANS-PARITY.md)）。算法来源见各模块与 [DCB 许可声明](DCB-NOTICE.txt)、[SLEEF 许可](LICENSE-BSL-1.0.txt)。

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

### 3.4 几何、像素、拉伸、算术、通道拆分与单张降噪（27 条）
- [x] `boxselect`：设置或清除当前会话选区，并与 `crop`/`fill`/`fill2` 联动（原版为非脚本交互命令，单元测试覆盖）。
- [x] `crop`：普通无 WCS FITS 裁切（支持显式坐标或当前选区）。
- [x] `mirrorx` / `mirrory` / `rotatePi`：普通无 WCS FITS 水平翻转、垂直翻转、180° 旋转。
- [x] `offset`：像素整体偏移。
- [x] `nozero`：零值替换。
- [x] `fill`：全图或指定区域常量填充。
- [x] `fill2`：带区域对称反射的常量填充（原版对照 8/16/32f 0 像素差）。
- [x] `neg`：负片反转（原版对照 8/16/32f 0 像素差）。
- [x] `log`：对数拉伸 LUT/浮点路径（原版对照 8/16 位 0 差，32f 最大差 `5.96e-8`）。
- [x] `asinh`：反双曲正弦拉伸（原版对照 8/16/32f 0 像素差）。
- [x] `mtf`：中调传输函数拉伸（原版对照 8/16/32f 0 像素差）。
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
