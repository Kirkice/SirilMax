# X-Trans 去马赛克对照（已批准边带差异）

基准：Siril **0.99.11**，提交 `5a77075076b8cc4265639d5c5d8f87508c9c20d9`。Rust 实现单遍 Markesteijn，沿用 Siril 的相机矩阵、CIELab 路径、行序与数据范围处理，未链接原版引擎。去马赛克与 `fix_xtrans` 的 AF 伪影修复是两项功能。

## 固定版 CLI 对照

`tools/parity_stack.py --suite demosaic` 包含三组 X-Trans 图案，各跑 `convert -debayer` 和 `preprocess -debayer`：

| 分组 | 图像 | 每份输出超差样本数 | 最大绝对差 |
|---|---|---:|---:|
| `demosaic-xtrans-top-uint16` | 48×48 TOP-DOWN | 336 | 1824 |
| `demosaic-xtrans-bottom-float32` | 80×81 BOTTOM-UP | 1376 | 0.0931485631 |
| `demosaic-xtrans-tiles-uint16` | 219×214 多分块 TOP-DOWN | 4371 | 10539 |

布局与所检元数据一致。所有超差样本均位于距图像边缘 **8、9 或 10 像素**处。报告中的 `differences_by_border_distance` 仅定位差异，不排除任何样本，不改变判定。六份输出经用户批准登记为 **approved_deviation**（检查项 `xtrans-uninitialized-homo-fringe`），校验器仍严格保证布局、元数据、0–7 px 边缘与 ≥11 px 全部内部像素精确一致。原有 38 份 Bayer / 浮点 AF 校正对照仍通过。

## 诊断依据

在固定版 `librtprocess/src/demosaic/markesteijn.cc` 中：

1. `homo` 与 `lab` 共用工作区，方向同质性只写入每块的 `[6, mrow-6) × [6, mcol-6)`。其余元素未初始化为同质性计数，可能含 Lab 浮点值的字节或未写入的旧存储。
2. 5×5 同质性求和在图像边缘的分块从局部坐标 3 开始，仍会读取该区域以外的计数。最后的 8 像素加权插值未覆盖全部受影响的带状区域。
3. 诊断复现：只在「Build homogeneity maps from the derivatives」之前清零 `ndir * ts * ts` 个 `homo` 字节，用 Siril 的 `rgb_cam = { 1.0f }`、48×48 uint16 夹具、单工作线程独立编译并调用核函数。对该诊断版的 6912 个样本，Rust 输出无差异。此诊断不能取代未修改的固定 CLI 对照。

Rust 将未计算的同质性计数置零，不依赖原版的工作区字节。此行为**已经用户批准登记为 `approved_deviation`**；仍需更多实拍和线程边界验证，整体发布门禁因其他待完成模块保持关闭。
