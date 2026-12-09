# Siril Max 缺失与待对齐功能全量清单（TODO）

**目标**：与 **Siril 0.99.11**（`5a77075076b8cc4265639d5c5d8f87508c9c20d9`）在 CLI、脚本、算法、文件格式、元数据、错误处理及所有用户可触达 GUI 功能上达到 **100% 1:1 完全一致**（同时保持默认图像优先工作台与 `--classic-ui` 双布局）。  
本清单逐模块核对上游源码目录（`src/core/`、`src/algos/`、`src/filters/`、`src/io/`、`src/registration/`、`src/stacking/`、`src/compositing/`、`src/opencv/`、`src/rt/`、`src/gui/`）以及 `tools/parity_inventory.py` 自动扫描的全部入口。

---

## 一、CLI 启动选项与运行时机制（缺 1 项 + 5 项待补全）

- [ ] **`-p` / `--pipe`**：命名管道双向通信模式（`src/core/pipe.c`，含 `status:`/`ready`/`log:` 协议、自定义输入输出管道路径）。
- [ ] **`-s -`（stdin 脚本）边界**：多行/长脚本、错误中止行为、EOF、编码与退出码完整对齐。
- [ ] **`-i` / `--initfile` 完整 libconfig 兼容**：补齐其余 ~75 个配置键（当前仅实现 `FITS_type`、`check_requires`）：
  - [ ] 预处理库与选项：`bias_lib`、`use_bias_lib`、`bias_synth`、`use_bias_synth`、`dark_lib`、`use_dark_lib`、`flat_lib`、`use_flat_lib`、`cfa`、`equalize_cfa`、`fix_xtrans`、`xtrans_af`、`xtrans_sample`、`debayer_algo`、`bayer_pattern`、`use_bayer_header`、`x_bayer_offset`、`y_bayer_offset`、`roworder_top_down`
  - [ ] 压缩与内存：`compress_enabled`、`compress_method`、`compress_quantization`、`compress_hcompress_scale`、`mem_mode`、`maxmem`、`maxmem_gb`、`swap_directory`、`extension`
  - [ ] 叠加默认项：`method`、`rejection`、`normalisation`、`sigma_low`、`sigma_high`、`percentile_low`、`percentile_high`、`linear_low`、`linear_high`
  - [ ] 天体测量/星表/光度：`focal`、`pitch`、`wcs_formalism`、`rgb_aladin`、`messier`、`ngc`、`ic`、`ldn`、`sh2`、`stars`、`user`、`gain`、`inner-radius`、`outer-radius`、`minval`、`maxval`、`user_black`、`user_qual`
  - [ ] RAW 解码设置：`auto_wb`、`cam_wb`、`bright`、`mul_0`、`mul_2`、`gamm_0`、`gamm_1`
  - [ ] GUI/杂项：`lang`、`theme`、`font_scale`、`icon_symbolic`、`show_thumbnails`、`thumbnail_size`、`selection_guides`、`position_compass`、`remember_winpos`、`is_maximized`、`main_w_pos`、`confirm_quit`、`scripts_paths`、`scripts_warning`、`check_update_at_startup`、`copyright`、`first_start_0_99_8`
- [ ] **全局设置持久化**：配置读写、工作目录切换记忆、临时/交换目录管理、用户脚本目录加载。
- [ ] **多线程与内存限制控制**：对齐 OpenMP 线程数（`setcpu`）与内存配额（`setmem`）。

---

## 二、CLI / 脚本命令全量缺口

> 原版 `src/core/command_list.h` 共 **118 条命令**：**72 条完全缺失**，**46 条已实现核心路径**（其中 39 条已由固定原版 CLI 脚本对照覆盖，7 条交互/会话命令已由单元测试覆盖，细节见 [DONE.md](DONE.md)）。

### 2.1 完全缺失的 72 条命令

#### A. 拉伸、直方图与色彩处理（7 条）
- [ ] `seqmtf sequencename low mid high [-prefix=]`（序列批量 MTF）
- [ ] `histo channel`（计算并导出通道直方图 CSV/统计）
- [ ] `clahe cliplimit tileSize`（`src/filters/clahe.c`：对比度受限自适应直方图均衡）
- [ ] `ddp level coef sigma`（数字显影处理）
- [ ] `satu coeff`（`src/filters/saturation.c`：色彩饱和度增强，含色相范围与背景阈值）
- [ ] `linear_match reference low high`（`src/gui/linear_match.c`：线性拟合色彩/亮度匹配）
- [ ] `visu low high`（调整显示截断范围）

#### B. 背景提取、噪声与图像增强 / 反卷积 / 频域（14 条）
- [ ] `subsky degree`（`src/algos/background_extraction.c`：多项式/RBF 背景梯度提取）
- [ ] `seqsubsky sequencename degree [-prefix=]`（序列批量背景提取）
- [ ] `bg`（计算并输出当前图背景中值）
- [ ] `bgnoise`（`src/algos/noise.c`：MRS/MAD 背景噪声估计）
- [ ] `stat`（`src/algos/statistics.c`：各通道统计均值/中值/标准差/MAD/最小/最大/背景）
- [ ] `seqstat sequencename output [option]`（序列全帧统计导出 CSV）
- [ ] `entropy`（图像香农熵计算）
- [ ] `gauss sigma`（`src/rt/gauss.cc`：高斯模糊）
- [ ] `unsharp sigma multi`（非锐化掩模锐化）
- [ ] `rl sigma corner_radius_boost iterations`（`src/filters/deconv.c` + `src/rt/deconvolution.cc`：Richardson-Lucy 反卷积）
- [ ] `rgradient xc yc dR dalpha`（`src/filters/rgradient.c`：旋转梯度滤波）
- [ ] `wavelet nbr_plan type`（`src/filters/wavelets.c` + `src/algos/pave.c`：à trous / B3-spline 小波分解）
- [ ] `wrecons c1 c2 c3 ...`（`src/algos/reconstr.c`：小波层加权重建）
- [ ] `fftd modulus phase` / `ffti modulus phase`（`src/filters/fft.c`：二维正/逆快速傅里叶变换）

#### C. 通道拆分、提取与合成（8 条）
- [ ] `split_cfa`（将单张 CFA 拆分为 4 个子通道 FITS）
- [ ] `seqsplit_cfa sequencename [-prefix=]`（序列 CFA 拆分）
- [ ] `extract NbPlans`（小波平面提取为独立 FITS）
- [ ] `extract_Ha`（单张 CFA 提取 Ha）
- [ ] `extract_Green`（单张 CFA 提取绿通道）
- [ ] `extract_HaOIII`（单张 CFA 提取 Ha + OIII）
- [ ] `seqextract_Green sequencename [-prefix=]`（序列 CFA 提取绿通道）
- [ ] `grey_flat`（CFA 平场灰度均衡化）

#### D. 像素算术、阈值与区域填充（已完成核心路径，移至 [DONE.md](DONE.md)）
> `iadd` / `isub` / `imul` / `idiv` / `fmul` / `fdiv` / `thresh` / `threshlo` / `threshhi` / `fill2` 均已实现并通过固定原版对照。

#### E. 坏点 / 美容修复（Cosmetic Correction）与 X-Trans 修复（10 条）
- [ ] `find_hot filename cold_sigma hot_sigma`（从暗场生成冷/热像素 `.lst` 列表）
- [ ] `find_cosme cold_sigma hot_sigma`（单张自动检测并修复冷热像素）
- [ ] `find_cosme_cfa cold_sigma hot_sigma`（单张 CFA 自动检测并修复冷热像素）
- [ ] `cosme [filename].lst`（按 `.lst` 列表修复单张冷热像素/坏行/坏列）
- [ ] `cosme_cfa [filename].lst`（按 `.lst` 列表修复单张 CFA）
- [ ] `seqfind_cosme sequencename cold_sigma hot_sigma [-prefix=]`
- [ ] `seqfind_cosme_cfa sequencename cold_sigma hot_sigma [-prefix=]`
- [ ] `seqcosme sequencename [filename].lst [-prefix=]`
- [ ] `seqcosme_cfa sequencename [filename].lst [-prefix=]`
- [ ] `fix_xtrans`：补齐整数路径（与原版 `rand()` 的分数抖动对齐）、内置相机型号与错误路径；浮点自定义取样矩形已对照，见 [DONE.md](DONE.md)。

#### F. 星点检测、PSF、光度测量与倾斜分析（10 条）
- [ ] `findstar`（检测当前图全部星点并填入星表）
- [ ] `setfindstar sigma roundness`（设置星点检测灵敏度与圆度阈值）
- [ ] `clearstar`（清空当前检测到的星点列表）
- [ ] `psf`（对选区执行单星 PSF 拟合与测光输出）
- [ ] `seqpsf`（对整个序列跟踪执行 PSF 与较差测光）
- [ ] `setmag magnitude` / `unsetmag`（设置/清除单张参考星等）
- [ ] `setmagseq magnitude` / `unsetmagseq`（设置/清除序列参考星等）
- [ ] `tilt [clear]`（`src/algos/ccd-inspector.c`：四角+中心 FWHM 传感器倾斜/曲率分析与可视化叠加）
- [ ] `cdg`（计算当前图/选区质心）

#### G. 几何变换与选区（3 条）
- [ ] `resample factor`（`src/opencv/opencv.cpp`：按系数重采样缩放，支持不同插值算法）
- [ ] `rotate degree [-nocrop]`（任意角度旋转，含是否自动裁切黑边与 WCS 更新）
- [ ] `seqcrop sequencename x y width height [-prefix=]`（序列批量裁切）

#### H. 其他图像格式导出（7 条）
- [ ] `savebmp filename`（导出 8-bit BMP）
- [ ] `savejpg filename [quality]`（导出 JPEG，支持质量参数）
- [ ] `savepng filename`（导出 8/16-bit PNG）
- [ ] `savepnm filename`（导出 PGM/PPM）
- [ ] `savetif filename`（导出 16-bit TIFF）
- [ ] `savetif8 filename`（导出 8-bit TIFF）
- [ ] `savetif32 filename`（导出 32-bit 浮点 TIFF）

#### I. 序列管理、转换、叠加扩展与系统命令（12 条）
- [ ] `convertraw basename [-debayer] [-fitseq] [-ser] [-start=index] [-out=]`（仅转换 RAW 文件）
- [ ] `link basename [-start=index] [-out=]`（对已有 FITS 建立符号链接/硬链接序列）
- [ ] `merge sequence1 sequence2 [sequence3 ...] output_sequence`（合并多个序列）
- [ ] `select from to` / `unselect from to`（按帧索引范围勾选/取消勾选序列帧）
- [ ] `stackall [type] [rejection] ...`（批量叠加当前目录下全部序列）
- [ ] `setcompress 0/1 [-type=rice|gzip1|gzip2|hcompress] [q] [hscale_factor]`（配置 FITS 压缩写入参数）
- [ ] `clear`（清空日志/状态）
- [ ] `ls`（列出工作目录文件）
- [ ] `help`（打印命令帮助信息，`src/core/siril_cmd_help.c`）
- [ ] `reloadscripts`（重新扫描脚本目录）

---

### 2.2 已有 24 条命令中尚未补齐的子选项与边界

- [ ] **`convert`**：视频转 SER、多图 HEIF 处理、符号链接（`FITS_symlink.c`）行为对齐。（`-debayer`、`-fitseq`、`-ser` 已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **`preprocess`**：
  - [ ] `-fix_xtrans`：补齐整数主暗场/偏置及异常输入对照（浮点主暗场路径见 [DONE.md](DONE.md)）。
  - [ ] `-debayer`：补齐 AMaZE、X-Trans、Super-pixel 与各算法的边界矩阵；已验证的 Bayer 路径见 [DONE.md](DONE.md)。
  - [ ] `-flip` 与更多边界组合核验（`-opt` 暗场优化、`-fitseq` 输出、`-bias==<expr>` 合成偏置及 FITSEQ/SER 序列校准已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **`register`**：
  - [ ] `-transf=fullaffine`（若适用）及配准插值算法选择（Nearest/Linear/Cubic/Area/Lanczos4）
  - [ ] 其他 4 种配准算法（见下方第四节）：单星 FWHM、2/3 星、行星表面 ECC、彗星/小行星配准
  - [ ] WCS 关键字变换（`-norot -drizzle` 及 FITSEQ/SER 容器配准已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **`stack`**：
  - [ ] 其他未覆盖的参数组合与报错边界（如非法阈值、空筛选集、取消清理）（非归一化浮点 FITS 叠加、FITSEQ/SER 容器输入及 `-norot -drizzle` 叠加前 2× 升采样已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **`save`**：压缩 FITS 输出（RICE / GZIP1 / GZIP2 / HCOMPRESS）、扩展 HDU 保存、位深转换与保存选项、`setext` 联动。
- [ ] **`crop` / `mirrorx` / `mirrory` / `rotatePi`**：带 WCS 的图像更新天体测量矩阵并重载 WCS；带扩展 HDU 的 FITS 处理；与交互选区/撤销栈联动。
- [ ] **`fmedian` / `rmgreen` / `fixbanding`**：边界宽度浮点 SIMD 边缘核查、单色/无效参数全覆盖错误用例。
- [ ] **`load`**：多图 HEIF 交互选择、压缩 FITS 读取、扩展 HDU / 多平面 FITS、RAW 非 CFA RGB 路径、X-Trans 识别、ICC Profile 与 EXIF 读取（`src/core/exif.cpp`、`src/core/icc_profile.c`）。

---

## 三、文件格式、序列容器与元数据缺口

- [ ] **FITS 完整支持**：
  - [ ] 压缩 FITS 读写（Tile-compressed FITS：RICE_1、GZIP_1、GZIP_2、HCOMPRESS_1，含 `quantization` 与 `hscale`）
  - [ ] 扩展 HDU（多 HDU FITS）读写与保留
  - [ ] 完整 FITS 头文件查看器与历史/注释卡片（`HISTORY`/`COMMENT`）记录
  - [ ] `ROWORDER`（`TOP-DOWN`/`BOTTOM-UP`）偏好切换与历史兼容
- [ ] **FITSEQ 容器（`src/io/fits_sequence.c`）**：
  - [ ] GUI 浏览与完整元数据边界验证（转换写入、预处理读写、配准读写、叠加读取已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **SER 序列写入（`src/io/ser.c` + `src/io/seqwriter.c`）**：
  - [ ] 时间戳头与尾块（trailer）写入（8/16 位单色/CFA/RGB SER 文件创建与帧写入、转换与预处理管线已完成并通过原版对照，见 [DONE.md](DONE.md)）
- [ ] **视频格式导入与序列导出（`src/io/films.c`、`src/io/avi_pipp/`、`src/io/mp4_output.c`、`src/io/sequence_export.c`）**：
  - [ ] 常见视频（AVI/MP4/MOV/MKV 等，对应上游 FFMS2/AVI-PIPP）读取与转 SER
  - [ ] 序列导出为：FITS、FITSEQ、TIFF、SER、AVI、MP4 (H.264)、MP4 (H.265)、WebM (VP9)
- [ ] **非 FITS 图像导出**：BMP、JPEG、PNG（8/16 位）、TIFF（8/16/32 位浮点，含压缩选项与版权/描述标签）、PGM/PPM（8/16 位）。
- [ ] **相机 RAW 与 HEIF 扩展验收**：
  - [ ] 更多机型 RAW（CR3/NEF/ARW/RAF/DNG/ORF/RW2 等）、RAW 直接 RGB 解码路径、非标准 CFA 阵列
  - [ ] HEIF 内 AV1 (AVIF) 与多图项选择
  - [ ] EXIF 元数据提取（焦距、ISO、快门、相机型号、拍摄时间）与 ICC 色彩配置文件处理

---

## 四、核心算法模块缺口

### 4.1 去马赛克（Demosaicing，`src/algos/demosaicing.c`、`src/algos/demosaicing_rtp.cpp`）
- [ ] `BAYER_AMAZE`。
- [x] `XTRANS`（Fujifilm 6×6 X-Trans）：已移植单遍 Markesteijn 并接入 `convert` / `preprocess`；6 项原版对照除距边缘 8–10 px 原版未初始化 `homo` 边带外全部精确一致，已批准登记为 `approved_deviation`（见 [XTRANS-PARITY.md](XTRANS-PARITY.md)）。
- [ ] `BAYER_SUPER_PIXEL`：候选只保留完整 2×2 CFA 像素块，输出尺寸为 `floor(width/2) × floor(height/2)`，奇数边界已有单测。原版 FITS 路径使用原尺寸读取缩小后的缓冲区；不复制越界读取，差异尚未批准。
- [ ] Bilinear、VNG、AHD、DCB、HPHD、IGV、LMMSE、RCD：扩展至更多尺寸、位深、CFA 排列和预处理组合；VNG 与 HPHD 仍需单独验证线程配置的影响。
- [ ] 补齐头部/手动 CFA 覆盖的全部组合，包括 X-Trans 与偏移、行序交互；已有手动 Bayer 对照见 [DONE.md](DONE.md)。

### 4.2 配准（Registration，`src/registration/`、`src/opencv/ecc/`）
> 当前仅实现 **DFT 平移**与 **Global Star Alignment**；以下 4 种配准方法缺失：
- [ ] **One Star Registration（单星 FWHM 跟踪，`register_shift_fwhm`）**
- [ ] **Two or Three Stars Registration（2/3 星配准，`src/registration/3stars.c`）**
- [ ] **Enhanced Correlation Coefficient（行星表面 ECC 配准，`src/opencv/ecc/`）**
- [ ] **Comet / Asteroid Registration（彗星/小行星按速度矢量配准，`src/registration/comet.c`）**
- [ ] 配准预览与叠加对比（`src/gui/registration_preview.c`）

### 4.3 天体测量、WCS 与星表标注（`src/algos/astrometry_solver.c`、`siril_wcs.c`、`annotate.c`、`search_objects.c`、`src/core/siril_world_cs.c`）
- [ ] **解析版（Plate Solver）**：在线星表查询（NOMAD/APASS/TYCHO2/GAIA/PPMXL/Bright Stars）+ 焦距/像元尺寸计算 + 星点匹配求解 WCS
- [ ] **WCS 读写与投影**：TAN/SIP 等 WCS 关键字解析、天球坐标 ↔ 像素坐标互转（光标实时显示 RA/Dec）
- [ ] **天体标注与检索**：Messier / NGC / IC / LDN / Sh2 / 亮星 / 用户星表叠加标注、罗盘方向指示、`search_objects` 对象检索
- [ ] **WCS 网格叠加**（`win.wcs-grid`）

### 4.4 色彩校准与合成（`src/gui/photometric_cc.c`、`src/algos/colors.c`、`src/compositing/`）
- [ ] **Photometric Color Calibration（PCC 光度色彩校准）**：基于解析版 WCS 与星表 B-V 色指数自动白平衡 + 背景中和
- [ ] **Manual Color Calibration（手动色彩校准）**：选区背景中和 + 白参考点校准
- [ ] **RGB / 窄带多通道合成（`src/compositing/`）**：自定义多通道波长/颜色映射、亮度通道（L-RGB）合成、通道自动对齐（`align_rgb.c`）

### 4.5 光度测量与质量分析（`src/algos/photometry.c`、`ccd-inspector.c`）
- [ ] 孔径测光（目标半径、背景内/外环半径、增益、信噪比、仪器星等与误差计算）
- [ ] 序列较差测光与光变曲线绘制/导出（`.dat` / CSV / PNG）
- [ ] CCD Inspector 倾斜分析（`tilt` 四角与中心 FWHM 多边形显示）

### 4.6 撤销 / 重做历史系统（`src/core/undo.c`）
- [ ] 多步撤销/重做栈（支持所有图像处理命令与界面操作、交换文件落盘管理、历史描述文本、与 `Ctrl+Z`/`Ctrl+Shift+Z` 绑定；当前仅在 Denoise 面板有单步内存撤销）

---

## 五、桌面 GUI 全量缺口（默认工作台 & `--classic-ui`）

> 上游 `src/gui/siril3.glade` 包含 **33 个窗口/对话框**、**72 个 Action**、**32 个快捷键**、**421 个信号处理器**。

### 5.1 缺失的 28+ 个对话框与窗口（逐一对应 `siril3.glade`）
- [ ] `histogram_dialog`：直方图变换（实时 MTF 滑块、黑/中/白点、自动拉伸 STF、对数刻度、剪裁像素百分比、通道联动）
- [ ] `asinh_dialog`：Asinh 拉伸对话框（实时预览）
- [ ] `background_extraction_dialog`：背景提取对话框（多项式阶数/RBF、网格自动采样点、鼠标手动增删采样点、叠加显示与减/除模式）
- [ ] `color_calibration`：手动色彩校准 + 光度色彩校准（PCC）对话框
- [ ] `linearmatch_dialog`：线性匹配对话框
- [ ] `satu_dialog`：色彩饱和度对话框（全局与各色相区间）
- [ ] `CLAHE_dialog`：CLAHE 对话框
- [ ] `deconvolution_dialog`：Richardson-Lucy 反卷积对话框
- [ ] `wavelets_dialog`：小波变换与逐层增益重建对话框
- [ ] `extract_wavelets_layers_dialog`：小波层提取对话框
- [ ] `rgradient_dialog`：旋转梯度对话框
- [ ] `dialog_FFT`：快速傅里叶变换对话框
- [ ] `cosmetic_dialog`：美容/坏点修复对话框（暗场自动、`.lst` 文件、CFA 开关）
- [ ] `composition_dialog`：RGB / LRGB / 窄带通道合成对话框
- [ ] `extract_channel_dialog`：通道拆分（RGB/HSL/HSV/CIE L*a*b*）对话框
- [ ] `split_cfa_dialog`：CFA 拆分对话框
- [ ] `crop_dialog`：裁切对话框（单张与序列裁切）
- [ ] `resample_dialog`：重采样缩放对话框（尺寸/百分比/插值方法）
- [ ] `rotation_dialog`：任意角度旋转对话框（自动裁切选项）
- [ ] `ImagePlateSolver_Dial`：天体测量解析对话框
- [ ] `search_objects`：天体目标搜索弹窗
- [ ] `stars_list_window`：动态 PSF 星点列表窗口（`PSF_list.c`，排序、筛选、导出、选中高亮）
- [ ] `StatWindow`：图像统计信息窗口（`statistics_list.c`）
- [ ] `file_information`：FITS 头文件查看与文件信息窗口
- [ ] `seqlist_dialog`：序列帧列表管理窗口（`sequence_list.c`，逐帧勾选/排除、设为参考帧、排序、查看位移/FWHM/圆度/质量）
- [ ] `savepopup`：完整保存对话框（FITS 位深/压缩/更新头、TIFF/PNG/JPEG/BMP/PNM 专属参数）
- [ ] `settings_window`：完整首选项设置窗口（`preferences.c`）
- [ ] `about_dialog` / `data_dialog` / 快捷键速查窗口（`siril-shortcuts.ui`）

### 5.2 主窗口画布与交互缺口
- [ ] **7 种显示拉伸模式**（当前仅基础线性 + 截断）：`Linear`、`Logarithm`、`Square root`、`Squared`、`Asinh`、`AutoStretch (STF)`、`Histogram Equalization`，以及负片显示（`win.negative-view`）与彩虹伪彩（`RAINBOW_COLOR`）
- [ ] **截断滑块（Lo/Hi）交互**：手动拖动/输入黑场白场滑块、`Chain` 通道联动、自动截断
- [ ] **画布缩放与平移**：鼠标滚轮以光标为中心缩放、中键/拖拽平移、工具栏 `Zoom In`/`Zoom Out`、`Fit`/`1:1`、状态栏实时显示像素坐标 `(x, y)`、RGB/单色像素值及 WCS `RA / Dec`
- [ ] **画布右键菜单与选区交互**：
  - [ ] 任意矩形选区绘制/调整（支持自由比例与锁定纵横比辅助线）
  - [ ] 右键菜单：`PSF`、`Pick Star`、`Crop`、`Crop Sequence`、`Statistics`、`Noise Estimation`、`Photometry` 等
- [ ] **画布叠加层**：星点圆圈与编号、倾斜分析多边形、背景提取采样点网格、WCS 天球网格、天体标注、构图辅助线
- [ ] **命令输入框（Command Line）**：主界面底部实时命令输入、历史记录（上下键）、自动补全、实时日志输出
- [ ] **主工具栏与菜单禁用占位按钮激活**：
  - [ ] `Open recent`（最近打开列表）
  - [ ] `Working directory`（切换工作目录按钮）
  - [ ] `Undo` / `Redo`（接入完整历史栈）
  - [ ] `Scripts` 菜单（自动扫描脚本目录并一键执行）
  - [ ] `Threads`（线程数调整）
  - [ ] `Bit depth`（16-bit / 32-bit 切换）
  - [ ] `Application menu`（汉堡菜单：首选项、快捷键、关于、检查更新、截图快照等）
  - [ ] `Plot` 面板完整交互：按 FWHM/wFWHM/Roundness/Background/Quality/X/Y 绘制散点/折线图，点击散点跳转/剔除帧，支持光变曲线导出
  - [ ] 全屏模式（`win.full-screen`）、隐藏/显示工具栏（`win.hide-show-toolbar`）、画布快照（`win.snapshot`）

### 5.3 快捷键全量对齐（32 项中缺 29 项）
> 当前仅绑定 `Ctrl+O`、`Ctrl+Shift+S`、`Ctrl+W`（及工作台专属 `Left`/`Right`/`Esc`/`Ctrl+J`）；以下原版快捷键待补齐：
- [ ] `Ctrl+S`（直接保存）、`Ctrl+Q`（退出）
- [ ] `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` / `Ctrl+1`（缩放控制）
- [ ] `Ctrl+Z` / `Ctrl+Shift+Z`（撤销 / 重做）
- [ ] `Ctrl+I`（负片变换）
- [ ] `Ctrl+Right` / `Ctrl+Left` / `Ctrl+Up` / `Ctrl+Down`（顺/逆时针 90° 旋转、水平/垂直镜像）
- [ ] `Ctrl+P`（首选项）、`F10`（应用菜单）、`Ctrl+F6`（动态 PSF 窗口）、`Ctrl+D`（切换工作目录）
- [ ] `Ctrl+Shift+A`（解析版）、`Ctrl+/`（搜索天体）、`Ctrl+Space`（选区拾星）
- [ ] `Ctrl+F`（全屏）、`Ctrl+T`（隐藏/显示工具栏）
- [ ] `F1`–`F7`（切换 Conversion / Sequence / Pre-Processing / Registration / Plot / Stacking / Output Logs 页面）

### 5.4 原版 72 个 Action 清单（待全部映射与验收）
- 应用级（5）：`app.about`、`app.open`、`app.preferences`、`app.save`、`app.save-as`
- 窗口/视图/文件（16）：`win.bit-depth`、`win.close`、`win.color-map`、`win.cwd`、`win.fits-header`、`win.full-screen`、`win.hide-show-toolbar`、`win.image-information`、`win.negative-view`、`win.redo`、`win.scripts`、`win.shortcuts`、`win.snapshot`、`win.undo`、`win.updates`、`win.wcs-grid`、`win.zoom-fit`、`win.zoom-in`、`win.zoom-one`、`win.zoom-out`
- 核心工作流页（8）：`win.conversion`、`win.sequence`、`win.seq-list`、`win.prepro`、`win.registration`、`win.plot`、`win.stacking`、`win.logs`
- 图像处理与分析（43）：`win.annotate-object`、`win.asinh-processing`、`win.astrometry`、`win.background-extr-processing`、`win.clahe-processing`、`win.color-calib-processing`、`win.cosmetic-processing`、`win.crop`、`win.deconvolution-processing`、`win.dyn-psf`、`win.evaluate-noise`、`win.fft-processing`、`win.fix-banding-processing`、`win.histo-processing`、`win.linearmatch-processing`、`win.medianfilter-processing`、`win.mirrorx-processing`、`win.mirrory-processing`、`win.negative-processing`、`win.pcc-processing`、`win.photometry`、`win.pickstar`、`win.psf`、`win.remove-green-processing`、`win.resample-processing`、`win.rgb-compositing-processing`、`win.rgradient-processing`、`win.rotation-processing`、`win.rotation270-processing`、`win.rotation90-processing`、`win.saturation-processing`、`win.search-object`、`win.seq-crop`、`win.seq-psf`、`win.split-cfa-processing`、`win.split-channel-processing`、`win.split-wavelets-processing`、`win.statistics`、`win.wavelets-processing`

---

## 六、整体验收与发布门禁缺口（对应 `docs/acceptance.json` 的 14 项 `requirement`）

- [ ] **`scope/pinned-native-gui`（当前 `blocked`）**：在 Windows 原生构建并启动固定提交（`5a770750`）的原版 Siril GUI，记录版本、构建选项与二进制哈希。
- [ ] **`scope/gui-open-fits`（当前 `blocked`）**：在原生 Windows 上对比固定版原版 GUI 与 Siril Max 启动窗口、打开同一 FITS 后的画布与控件状态。
- [ ] **`scope/gui`**：在同平台完成全部主窗口、菜单、设置、33 个对话框、动态控件、32 个快捷键、任务取消与错误状态的交互与截图对照。
- [ ] **`scope/commands`**：为全部 118 条命令与 6 个启动参数建立合法/非法/默认/非默认用例并挂接至 `parity_checklist.py`。
- [ ] **`scope/formats`**：补齐压缩 FITS、扩展 HDU、WCS、截断/损坏文件、覆盖行为、SER 写、FITSEQ、视频及全部非 FITS 导出回环对照。
- [ ] **`scope/calibration-cfa`**：补齐 AMaZE、X-Trans、Super-pixel 与各算法边界对照，并核对 X-Trans AF 整数路径；`-opt`、合成偏置和已对照去马赛克路径见 [DONE.md](DONE.md)。
- [ ] **`scope/registration`**：补齐单星/2-3星/ECC/彗星配准、插值选项、`-norot -drizzle` 叠加升采样、WCS 与容器序列对照。
- [ ] **`scope/stack-containers`**：补齐 SER/FITSEQ 堆叠、非归一化浮点、跨会话统计缓存、取消清理与异常边界对照。
- [ ] **`scope/geometry-wcs`**：补齐实拍带 WCS 图像的 `crop`/`mirror`/`rotate`/`resample` 对照与 GUI 选区/撤销验证。
- [ ] **`scope/postprocessing`（含 `fmedian`/`rmgreen`/`fixbanding`）**：补齐全部后期命令/对话框的默认、非默认、非法输入与 GUI 交互对照（当前仅单张中值/SCNR/条带 CLI 与中值 GPUI 点击通过）。
- [ ] **`scope/shipped-workflows`**：补齐实拍单色数据集跑 `Mono_Preprocessing.ssf`，以及跨容器/边界实拍验证。
- [ ] **最终发布门禁**：`python tools/parity_checklist.py <pinned-source> --report <all.json> --candidate <exe> --require-all` 返回 `release_gate: true` 且退出码 `0`。
