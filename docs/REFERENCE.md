# 固定版本对照构建

唯一基准：Siril `5a77075076b8cc4265639d5c5d8f87508c9c20d9`。官方 [CI 记录](https://gitlab.com/free-astro/siril/-/pipelines/376822317)中有对应提交的 Windows 和 Linux 构建，但该流水线的夜间构建产物已过期。不要用相邻的发布版本替代。

## Linux / WSL

在隔离的 Debian 11（Bullseye）环境内安装上游 Meson 构建依赖。使用发行版提供的 OpenCV 4.5、GTK 3、CFITSIO、FFmpeg 4 等；这些依赖仅用于对照，不进入 Rust 应用。普通 Windows 同平台 GUI 验收仍需要 Windows 原版，可参照该提交中的 `build/windows/` 和 `.gitlab-ci.yml`。

```sh
apt-get install --no-install-recommends \
    ca-certificates git build-essential cmake pkg-config meson ninja-build \
    intltool desktop-file-utils gettext hicolor-icon-theme \
    libexiv2-dev libgtk-3-dev libcfitsio-dev libfftw3-dev libgsl-dev libconfig-dev \
    libopencv-dev librsvg2-dev libraw-dev libffms2-dev libtiff-dev libjpeg-dev \
    libheif-dev libpng-dev libavformat-dev libavutil-dev libavcodec-dev \
    libswscale-dev libswresample-dev libcurl4-gnutls-dev wcslib-dev libjson-glib-dev

git clone --no-checkout https://gitlab.com/free-astro/siril.git reference-source
cd reference-source
git checkout --detach 5a77075076b8cc4265639d5c5d8f87508c9c20d9
git submodule update --init subprojects/librtprocess
meson setup _build --buildtype=release --prefix="$PWD/_install"
ninja -C _build install
./_install/bin/siril-cli --version
```

保留 Meson 配置摘要、`git rev-parse HEAD`、`git submodule status`、依赖版本及可执行文件哈希。必须实际运行版本检查，预期是 `siril 0.99.11-5a770750`。要在 Windows 测试 Rust CLI 并以 WSL 中的原版作数值基准，传 `--reference-wsl <发行版名称> <WSL内原版CLI路径>`；对照工具转换夹具路径，并在报告中区分 WSL 与 Windows 原生对照。

```powershell
python tools/parity_stack.py --suite all --reference-wsl $Distro $ReferenceCli --candidate ./target/debug/siril-max-cli.exe
```

## 已运行的基准

- Debian 11 amd64 / WSL2，Meson release、OpenMP 开启、其他构建选项默认；`librtprocess` 子模块为 `427e59810d3d2e177da67186952841cb92daccfc`。
- GCC 10.2.1、OpenCV 4.5.1、GTK 3.24.24、CFITSIO 3.49、GLib 2.66.8。
- 原版 CLI SHA-256：`2f053a1b4d05451824656087b0e48fe043f554f73cd97f11dfdd45b803685140`；原版 GUI SHA-256：`1610ea8bbbaf797fe6fe5c9b8df7efc2f7eed935bd4186ae86a86cfab5d6b470`。原版 GUI 已在 Xvfb 启动，尚未进行操作对照。

### Netpbm 初始化诊断（非正式验收）

在独立源码工作树中，仅在 `import_pnm_to_fits` 读取 `fit->ry` 后、进入样本转换之前增加 `fit->naxes[0] = fit->rx; fit->naxes[1] = fit->ry; fit->type = DATA_USHORT;`。给该诊断 CLI 的 `--version` 加 `-netpbm-diagnostic` 后缀，避免误用为正式基准。用相同的 P5/P6 输入重复执行 `load` → `save` 核对样本。正式测试仍用上述未修改的 CLI；应用运行也不依赖诊断二进制。

跨系统 CLI 结果若有差异，要先排查实现、依赖和平台的各自影响；这不替代 Windows GUI 交互和工作流验收。原版构建和测试工具只用于开发时比对，程序运行时不依赖它们。
