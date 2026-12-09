# Siril 复刻里程碑

当前基准为 Siril 0.99.11，提交 `5a77075076b8cc4265639d5c5d8f87508c9c20d9`。本清单只追踪 Rust + GPUI 实现与该版本的差异；有实现且通过原版对照验证，才算对齐。

| 模块 | 上游入口（相对于上游仓库） | 进度 |
|---|---|---|
| 主窗口和画布 | `src/gui/siril3.glade`、`src/gui/image_display.c` | 主界面已对照固定版调整转换页默认状态、窄画布与宽操作区、单色 B&W、工具栏和命令区；直接使用固定版 SVG。仍缺若干控件功能、菜单、快捷键及原生 Windows 同版本验收 |
| 单张图像 | `src/io/image_format_fits.c`、`src/io/single_image.c` | Rust 支持部分未压缩 FITS 与常见光栅与 IRIS PIC 输入，共用 GUI／脚本导入路径。BMP、PNG、TIFF 和五种 JPEG 夹具通过原版对照；PGM、PPM 已采用显式二进制 Netpbm 读取；未修改原版的 8 位对照受上游缺陷阻塞 |
| FITS 写入 | `src/io/image_format_fits.c`、`src/gui/save_dialog.c` | 部分实现：保存未压缩主 HDU，保留源位深、缩放和原始元数据卡片；缺原版保存选项、数值转换与扩展 HDU 支持 |
| 序列与 SER | `src/io/sequence.c`、`src/io/seqfile.c`、`src/io/ser.c` | 部分实现：解析 `.seq`、定位参考帧和逐帧浏览；读取 8/16 位 SER 的单通道、CFA 原始帧及 RGB/BGR；支持 DFT／星点平移量读写；缺完整 GUI 序列编辑、其余配准数据支持、SER 写入和其他容器支持 |
| 校准与去马赛克 | `src/core/preprocess.c`、`src/core/arithm.c`、`scripts/OSC_Preprocessing.ssf` | 部分实现：单张和普通 FITS 序列的浮点偏置／暗场／平场校准；`preprocess -bias -flat` → `stack` 的 22 个 FITS 产物通过原版对照。脚本已接入 `-dark` 默认热像素修复，12 个产物逐像素一致；CFA 平场均衡另有 6 个产物逐像素一致；脚本已接入默认 Bayer RCD 去马赛克与普通 FITS 序列 Ha／OIII 提取；其他去马赛克算法与暗场优化待补齐 |
| 配准 | `src/registration/registration.c`、`src/registration/global.c`、`src/algos/star_finder.c`、`src/algos/PSF.c` | 部分实现：选区 DFT，以及全局星点的 `-norot` 平移分支（高斯 PSF 拟合、亚像素位移、FWHM 和配准失败帧标记）；普通 FITS 序列支持单应性（默认）、仿射及平移重采样，生成 `r_` 序列并排除失败帧；四种合成 FITS 配准路径的 18 项原版 CLI 对照通过。已实现全局星点配准的 2× Drizzle 输出；星点匹配、WCS、`-norot -drizzle`、容器写入及其他配准方法尚未完整对齐 |
| 叠加 | `src/stacking/` | 部分实现：求和、平均、中值、逐像素最大值／最小值；平均支持七种像素拒绝。平均和中值支持四种归一化，平均可按背景噪声加权；支持 FWHM、加权 FWHM、圆度与质量筛选。已接入输出精度、输出归一化、`.seq` 统计回写和曝光时间聚合；普通 FITS 的 102 个原版 CLI 对照通过。其他容器、未覆盖的边界和完整 GUI 参数一致性仍需验收 |
| 图像后期 | `src/algos/`、`src/filters/` | 部分实现：普通无 WCS FITS 的脚本裁切、翻转和 180° 旋转；另已实现普通 FITS 的 `offset`、`nozero` 和 `fill`（全图和选区），15 个固定版像素结果通过；其余后处理待实现 |
| 脚本和 CLI | `src/core/command_list.h`、`src/main-cli.c`、`scripts/` | 部分实现：`-d`／`-s`、`requires`、`cd`、`load`、`save`、`close` 和校准／`register`／叠加命令子集；五份随附英语脚本的合成工作流已通过；实拍数据及 CLI 参数边界待验收 |

已在 Windows 构建并通过 61 项 Rust 测试，包括合成仿射／单应性星场的 `register` → `stack`、输出冲突及取消清理、亚像素星点位移、失败帧排除、`.seq` 平移回读、FITS/SER 坐标方向、配准后叠加，以及跨磁盘块的 RGB 中值叠加。桌面程序启动验证打开了普通 `.seq`、独立 SER 文件和 SER 关联 `.seq`；诊断 CLI 之外还运行了 `.ssf` 校准与叠加并核对输出像素。这些测试不等同于原版对照验收。固定提交的原版 CLI 和 GUI 已独立在 Debian 11 / WSL 构建，详见 [构建及复跑](REFERENCE.md)；没有用系统安装的 Siril 1.4.4 代替。

`tools/parity_stack.py` 对两个 CLI 使用相同的 `.ssf` 和 FITS 夹具。通过 **102/102** 个结果对照（UINT8 单色 22、UINT16 单色 22、FLOAT32 单色 18、带平移的 UINT16 RGB 22、带平移的 FLOAT32 RGB 18）。101 个结果像素完全一致，另外一个浮点结果最大绝对差为 `2.91e-11`；整数结果逐像素一致，所有用例的尺寸、位深和选定曝光／对象元数据一致。只证明本套用例通过，不代表整个叠加模块或整个程序已经验收。`--candidate-only` 仍仅检查产物可读。

`--suite calibration` 对比 UINT16／FLOAT32 普通序列的偏置与平场校准后 20 帧，以及两个归一化叠加结果，22 个产物的像素完全一致。`--suite all --upstream <固定提交的源码目录>` 运行全部对照。

`--suite geometry` 已通过 16 项原版 CLI 对照：12 个普通 FITS 的 `crop`、`mirrorx`、`mirrory`、`rotatePi` 图像结果，4 个错误场景的退出码、关键提示和无输出检查。WCS、可交互选区和撤销不在这批结果内。叠加、校准与几何用例共 **140/140** 通过。

`--suite registration` 对照四种 CLI 配准路径产生的帧清单、参考帧、位移和 FITS 图像。**18/18** 通过：`-norot` 3/3、Shift、Affine 和 Homography 各 5/5。此前 Affine 和 Homography 分别有 40 和 38 个整数像素差 1；原因是原版在自上而下坐标系以 `float` 表示拟合输入，Rust 原先保留了双精度。微小变换差异跨过了 `1/32` 像素插值表的量化边界。对齐精度和转换时机后，两种重采样及后继叠加的像素均完全一致。先前 158 项对照在本轮全部通过。合成配准夹具使用大于 1 MiB 的帧；更小的帧曾触发原版整 MiB 内存估算的除零，须单独验证该边界。

`--suite formats`：**17 项原版一致，2 项批准差异**（包括新增有符号单色／RGB PIC）。BMP／PNG／TIFF 和五种 JPEG 转 FITS、四种 SER 的求和，以及 FITS 转换的两个有序输出和求和产物均逐像素一致。原 JPEG 夹具的 196 个差异来自解码阶段：旧 IDCT 的舍入与原版不同，4:2:0 上采样还分两步舍入；原版 libjpeg 则在插值组合后统一舍入。换用纯 Rust 的 `libjpeg-turbo-rs`，显式选择准确整数 IDCT 和高质量色度插值。原夹具及灰度、4:4:4、4:2:2、渐进 4:2:0 夹具均为零误差。

**PGM／PPM：** 原版把宽高读到 `rx/ry`，但灰度／RGB 转换按尚未设置的 `naxes[0..1]` 循环，因此 8 位 PGM、8/16 位 PPM 可能跳过填充像素。Rust 端使用独立 P5／P6 读取器，先校验尺寸，逐行读取并写入 FITS 通道平面，保留 32767 的样本范围而不拉伸。对独立诊断版（仅修复原版轴长和数据类型初始化）使用同一 8 位夹具及 32767／65535 的 16 位夹具，两次独立解码均稳定，6/6 个 FITS 逐样本一致，行序元数据也一致。用户批准这两项差异：仍保留未修改原版的对照结果，但只要候选从同一源文件逐样本还原像素、尺寸、位深与行序，就记为 `approved_deviation`，不计作与原版逐像素一致。不放宽整数容差。还未覆盖这些格式的全部模式、导出、RAW 和压缩 FITS。

`--suite dark`：**18/18**。原有 12 个暗场／坏点产物和新增 6 个 `-equalize_cfa` 产物均逐像素一致；新增用例覆盖两种 Bayer 对角分支、浮点和强制 16 位输出。校准顺序为减偏置、减暗场、除以归一化平场、按母暗场热像素图修复。脚本默认用 `中位数 + 3σ` 检测热像素，不修复冷像素。夹具覆盖单色 UINT16／FLOAT32、Bayer 同相位邻域、强制 16 位、RGB／X-Trans 跳过暗场坏点修复，以及边缘和相邻热像素。

`--suite shipped`：5 份安装的英语 `.ssf` 均用原文执行。`Mono_Preprocessing` 用同一夹具执行通过，10 个中间 FITS 及最终 `result.fit` 的像素完全一致。此前最大绝对差为 `1.0234e-5`；逐阶段检查定位到第三帧的星点拟合窗口：原版在自上而下坐标用半开区间，Rust 在 FITS 自下而上坐标沿用同一端点，导致窗口偏一行。正确反转半开区间后无需放宽容差。四份 OSC 脚本的 **5/5 个最终 FITS 和 32/32 个中间检查点逐样本一致**。已补齐 `preprocess -debayer` 的默认 Bayer RCD、`seqextract_Ha`／`seqextract_HaOIII` 的普通 FITS 路径，以及 `register -drizzle` 的全局星点配准 2× 输出（参考帧最近邻，其他帧按投影变换重采样）。Ha 半分辨率帧的星心偏差曾被 Rust 较窄的匹配窗口提前剔除；改为在较宽的配对中按固定阈值做 RANSAC，并对内点做单应性细化后，Ha 配准帧和叠加产物均为零误差。相关数值流程参见 [OpenCV 归属声明](OPENCV-NOTICE.txt)。两端的 `OSC_Extract_HaOIII` 均先写出两个 FITS，再于第 79 行尝试 `load OIII_result`（不带扩展名）时报错并以 1 退出；其余脚本以 0 退出。未修改脚本或放宽容差。这些合成测试不代表实拍结果。另用 Colmic M20 相机原始帧的无重采样裁切跑完四个原样 OSC 脚本：早期两帧对照在第二帧配准输出首次超差。修复 PSF 拟合和 RCD 尾块后，三帧裁切的默认 OSC 脚本已实现 12 个中间 FITS 和最终产物零像素差；直接对 PSF 雅可比作带主元 QR 分解后，另三份实拍脚本也已复验：Ha／HaOIII 最终产物无像素差，WithDrizzle 在原 1e-7 容差内。见[实拍验收记录](ACCEPTANCE.md)。实拍单色、其他去马赛克算法、容器路径和 `-norot -drizzle` 的叠加时升采样不在本轮通过范围。

安装 Windows 相机解码 DLL 后，现有 242 项 CLI 回归为 **239 项对照通过、3 项批准差异、无未通过用例**。两种格式列表参数均与原版一致；新增 Kodak KDC、Canon CR2 和 HEIC 主图转换三项整数像素及已检查元数据一致。不代表所有 RAW／HEIF 变体通过。目标目录缺少脚本时，固定原版崩溃、Rust 明确报错退出 1 且不执行同名脚本、不生成文件，已按用户批准例外通过。Windows GUI 五项隔离桌面冒烟通过，未截图、未切换桌面；原生同平台验收仍阻塞。

[逐项验收清单](ACCEPTANCE.md)连接原版入口、尚未细化的范围和可执行对照证据；不会把一个样例或入口本身算作整项通过。
