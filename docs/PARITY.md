# Siril 复刻里程碑

当前基准为 Siril 0.99.11，提交 `5a77075076b8cc4265639d5c5d8f87508c9c20d9`。本清单只追踪 Rust + GPUI 实现与该版本的差异；有实现且通过原版对照验证，才算对齐。

| 模块 | 上游入口（相对于上游仓库） | 进度 |
|---|---|---|
| 主窗口和画布 | `src/gui/siril3.glade`、`src/gui/image_display.c` | GPUI 骨架，包括图像区、处理页签和日志；布局、菜单、快捷键尚未全面对齐 |
| 单张图像 | `src/io/image_format_fits.c`、`src/io/single_image.c` | Rust 支持部分未压缩 FITS 与六种常见光栅输入，共用 GUI／脚本导入路径。BMP、PNG、TIFF 的本轮夹具通过原版对照；JPEG、PGM、PPM 尚有差异 |
| FITS 写入 | `src/io/image_format_fits.c`、`src/gui/save_dialog.c` | 部分实现：保存未压缩主 HDU，保留源位深、缩放和原始元数据卡片；缺原版保存选项、数值转换与扩展 HDU 支持 |
| 序列与 SER | `src/io/sequence.c`、`src/io/seqfile.c`、`src/io/ser.c` | 部分实现：解析 `.seq`、定位参考帧和逐帧浏览；读取 8/16 位 SER 的单通道、CFA 原始帧及 RGB/BGR；支持 DFT／星点平移量读写；缺完整 GUI 序列编辑、其余配准数据支持、SER 写入和其他容器支持 |
| 校准与去马赛克 | `src/core/preprocess.c`、`src/core/arithm.c`、`scripts/OSC_Preprocessing.ssf` | 部分实现：单张和普通 FITS 序列的浮点偏置／暗场／平场校准；`preprocess -bias -flat` → `stack` 的 22 个 FITS 产物通过原版对照。缺去马赛克、坏点修复、暗场优化和其他精度路径 |
| 配准 | `src/registration/registration.c`、`src/registration/global.c`、`src/algos/star_finder.c`、`src/algos/PSF.c` | 部分实现：选区 DFT，以及全局星点的 `-norot` 平移分支（高斯 PSF 拟合、亚像素位移、FWHM 和配准失败帧标记）；普通 FITS 序列支持单应性（默认）、仿射及平移重采样，生成 `r_` 序列并排除失败帧；四种合成 FITS 配准路径的 18 项原版 CLI 对照通过。星点匹配和 WCS 尚未完整对齐，缺 Drizzle、容器写入及其他配准方法 |
| 叠加 | `src/stacking/` | 部分实现：求和、平均、中值、逐像素最大值／最小值；平均支持七种像素拒绝。平均和中值支持四种归一化，平均可按背景噪声加权；支持 FWHM、加权 FWHM、圆度与质量筛选。已接入输出精度、输出归一化、`.seq` 统计回写和曝光时间聚合；普通 FITS 的 102 个原版 CLI 对照通过。其他容器、未覆盖的边界和完整 GUI 参数一致性仍需验收 |
| 图像后期 | `src/algos/`、`src/filters/` | 部分实现：普通无 WCS FITS 的脚本裁切、翻转和 180° 旋转；其余后处理待实现 |
| 脚本和 CLI | `src/core/command_list.h`、`src/main-cli.c`、`scripts/` | 部分实现：`-d`／`-s`、`requires`、`cd`、`load`、`save`、`close` 和校准／`register`／叠加命令子集；尚不支持原版自带脚本的完整流程 |

已在 Windows 构建并通过 51 项 Rust 测试，包括合成仿射／单应性星场的 `register` → `stack`、输出冲突及取消清理、亚像素星点位移、失败帧排除、`.seq` 平移回读、FITS/SER 坐标方向、配准后叠加，以及跨磁盘块的 RGB 中值叠加。桌面程序启动验证打开了普通 `.seq`、独立 SER 文件和 SER 关联 `.seq`；诊断 CLI 之外还运行了 `.ssf` 校准与叠加并核对输出像素。这些测试不等同于原版对照验收。固定提交的原版 CLI 和 GUI 已独立在 Debian 11 / WSL 构建，详见 [构建及复跑](REFERENCE.md)；没有用系统安装的 Siril 1.4.4 代替。

`tools/parity_stack.py` 对两个 CLI 使用相同的 `.ssf` 和 FITS 夹具。通过 **102/102** 个结果对照（UINT8 单色 22、UINT16 单色 22、FLOAT32 单色 18、带平移的 UINT16 RGB 22、带平移的 FLOAT32 RGB 18）。101 个结果像素完全一致，另外一个浮点结果最大绝对差为 `2.91e-11`；整数结果逐像素一致，所有用例的尺寸、位深和选定曝光／对象元数据一致。只证明本套用例通过，不代表整个叠加模块或整个程序已经验收。`--candidate-only` 仍仅检查产物可读。

`--suite calibration` 对比 UINT16／FLOAT32 普通序列的偏置与平场校准后 20 帧，以及两个归一化叠加结果，22 个产物的像素完全一致。`--suite all --upstream <固定提交的源码目录>` 运行全部对照。

`--suite geometry` 已通过 16 项原版 CLI 对照：12 个普通 FITS 的 `crop`、`mirrorx`、`mirrory`、`rotatePi` 图像结果，4 个错误场景的退出码、关键提示和无输出检查。WCS、可交互选区和撤销不在这批结果内。叠加、校准与几何用例共 **140/140** 通过。

`--suite registration` 对照四种 CLI 配准路径产生的帧清单、参考帧、位移和 FITS 图像。**18/18** 通过：`-norot` 3/3、Shift、Affine 和 Homography 各 5/5。此前 Affine 和 Homography 分别有 40 和 38 个整数像素差 1；原因是原版在自上而下坐标系以 `float` 表示拟合输入，Rust 原先保留了双精度。微小变换差异跨过了 `1/32` 像素插值表的量化边界。对齐精度和转换时机后，两种重采样及后继叠加的像素均完全一致。先前 158 项对照在本轮全部通过。合成配准夹具使用大于 1 MiB 的帧；更小的帧曾触发原版整 MiB 内存估算的除零，须单独验证该边界。

`--suite formats`：**10/13**。BMP／PNG／TIFF 转 FITS、四种 SER 的求和，以及 FITS 转换的两个有序输出和求和产物均逐像素一致。JPEG 最大误差 2；PGM／PPM 最大误差 229／249，不放宽整数容差。还未覆盖这些格式的全部模式、导出、RAW 和压缩 FITS。

`--suite shipped`：固定构建安装的 5 份英语 `.ssf` 均用原文执行，6 个最终产物均未通过。候选目前在 `preprocess -dark=dark_stacked` 停止，已能通过之前的 FITS 转换及偏置、平场和暗场母帧步骤。原版的 4 份脚本正常结束；`OSC_Extract_HaOIII` 产生两个 FITS，但在第 79 行尝试 `load OIII_result`（不带扩展名）时退出。这个上游行为暂留为失败证据，不修改脚本。

全套 CLI 为 **168/177**。GUI 另行采集原版空窗口和开图截图，Windows 原生同平台验收仍阻塞。

[逐项验收清单](ACCEPTANCE.md)连接原版入口、尚未细化的范围和可执行对照证据；不会把一个样例或入口本身算作整项通过。
