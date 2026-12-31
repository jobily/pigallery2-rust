# PiGallery 2 (Rust)

官方 [PiGallery 2](https://github.com/bpatrik/pigallery2) 的 **Rust 重写版**：零第三方依赖、单文件二进制、内建真实 Angular 前端，兼容原版 `/pgapi` 接口与 `config.json` 配置格式。

[![Build](https://github.com/jobily/pigallery2-rust/actions/workflows/build.yml/badge.svg)](https://github.com/jobily/pigallery2-rust/actions/workflows/build.yml)

## 特性

- **零依赖单二进制**：不用 `Cargo.toml`、不拉 crates.io，直接 `rustc` 编译 `src/main.rs` 出可执行文件；静态链接 musl 后可直接扔到 NAS 盒子上跑。
- **真实 PiGallery 2 前端**：原版 Angular 前端（约 113 个静态资源）内嵌进二进制，浏览器界面与官方一致，登录、相册、搜索、后台设置全部可用。
- **`/pgapi` 接口兼容**：`Message<T>` / `ContentWrapper` / `DirectoryDTO` / `MediaDTO` / `SearchQueryDTO` 等结构与官方后端对齐，支持 URL 缩短搜索键（`{"t":100,"v":"2026"}`）。
- **真实 SQLite 存储**：自实现 SQLite 3（4096B 页、B-tree 内/叶页分裂、溢出页、`sqlite_master`），`PRAGMA integrity_check = ok`，索引数据落盘为标准 `.db` 文件。
- **图片格式全覆盖**：
  - JPEG / PNG：纯 Rust 解码 + 缩放 + JPEG 编码，真正生成缩略图；
  - **WebP**：完整实现 VP8L（无损，含 Predictor/Color/SubtractGreen/ColorIndexing 变换、Color Cache、Meta Huffman、LZ77）与 VP8（有损，RFC 6386 布尔算术解码、帧内预测、WHT/DCT 逆变换、in-loop 去块滤波），对照 libwebp v1.6.0 逐像素校准；
  - **RAW / HEIC / AVIF**：从 DNG/ARW 等 TIFF 系 RAW 的 IFD/SubIFD 提取内嵌 JPEG 预览，从 HEIC/AVIF 的 `meta/iloc` 提取内嵌缩略图；
  - **视频**：优先 MP4 `covr` 封面 → 系统 `ffmpeg` 抽帧 → 占位 JPEG，保证永远有图；
  - GIF / WebP 动图等浏览器原生格式直接透传。
- **认证与分享**：自实现 bcrypt（Blowfish）密码哈希、HMAC 会话、角色（Admin/User/Guest）、分享链接会话。
- **后台索引**：首次启动后台扫描照片目录，索引期间服务照常监听响应。

## 构建

本机构建（只需 rustc）：

```sh
sh build.sh
# 等价于
rustc --edition 2021 -O -C strip=symbols src/main.rs -o pigallery2-rust
```

交叉编译（盒子版本）：

```sh
TARGET=aarch64-unknown-linux-musl OUT=dist/pigallery2_rust_linux_aarch64 sh build.sh
TARGET=armv7-unknown-linux-musleabihf OUT=dist/pigallery2_rust_linux_armv7 sh build.sh
```

需要先 `rustup target add <target>`；musl 目标用 `rust-lld` 静态链接，无需目标机 libc。

## CI / 产物

`.github/workflows/build.yml` 每次 push 到 `main` 自动：

1. 编译并运行全部单元测试（`rustc --test`）；
2. 校验内嵌前端 JS 语法（`node --check`）；
3. 交叉编译 7 个产物（含 Windows ARM64）（按 CPU 架构区分）并发布 GitHub Release：
   - `pigallery2_rust_linux_armv7` — 玩客云 wanos（S805 / armv7l）
   - `pigallery2_rust_linux_aarch64` — 64 位 ARM 盒子通用：比特米盒 HiNAS（S905X）与我家云 L1 Pro（RK3328）共用同一产物
   - `pigallery2_rust_windows_x64.exe` — Windows 10/11 x64
   - `pigallery2_rust_linux_x86` — Linux 32 位 x86
   - `pigallery2_rust_linux_x86_64` — 通用 Linux 64 位 x86_64（含飞牛 OS fnOS，与 fnos 产物合并）
   - `pigallery2_rust_windows_arm64.exe` — Windows on ARM（aarch64）
   - `pigallery2_rust_windows_x86.exe` — Windows 32 位 x86

版本号由仓库根目录的 `VERSION` 文件驱动（当前 `1.5`）；每次功能更新递增，Release tag 为 `v1.5`、`v1.6`、… 依此类推。

到 [Releases](https://github.com/jobily/pigallery2-rust/releases) 下载对应平台的单个文件即可，无需安装任何依赖。

## 运行

```sh
./pigallery2-rust \
  --Server-port=8080 \
  --Media-folder=/mnt/sda1/photos \
  --Database-dbFolder=/opt/pigallery2/db \
  --Frontend-folder=/opt/pigallery2/dist
```

常用 CLI 覆盖项（与官方 PiGallery 2 相同风格）：

| 参数 | 说明 |
|---|---|
| `--Server-port` | 监听端口，默认 8080 |
| `--Media-folder` | 照片目录 |
| `--Database-dbFolder` | SQLite 数据目录 |
| `--Frontend-folder` | 前端资源目录（内嵌前端时可省） |
| `--Users-authenticationRequired` | 是否需要登录，默认 true |

默认管理员 `admin / admin`（首次运行自动创建，请尽快修改）；也可直接沿用官方 PiGallery 2 的 `config.json`，用户、缩略图尺寸、排序等配置项与原版兼容。

## 部署（Linux 盒子 systemd 示例）

```ini
# /etc/systemd/system/pigallery2-rust.service
[Unit]
Description=PiGallery 2 (Rust)
After=network.target

[Service]
ExecStart=/opt/pigallery2-rust/pigallery2_rust_aarch64 \
  --Server-port=8090 --Media-folder=/mnt/sda1/photos \
  --Database-dbFolder=/mnt/sdb1/pigallery2/db_rust
Restart=always

[Install]
WantedBy=multi-user.target
```

```sh
systemctl daemon-reload
systemctl enable --now pigallery2-rust
```

## 测试

```sh
rustc --edition 2021 --test src/main.rs -o tests && ./tests
```

覆盖：SQLite（6000 行 B-tree 压力、`integrity_check`）、bcrypt、会话/分享、搜索短键、WebP VP8L/VP8 逐像素样本、官方 10 种诊断图片格式端到端缩略图等 47 项。

## 与官方源码的对照

以官方 TypeScript/Node 实现为逐项参照重写：

- `src/backend/routes/*` → `src/api.rs`
- `src/backend/model/*` → `src/db.rs` / `src/indexer.rs` / `src/search.rs`
- `src/common/SupportedFormats.ts` + sharp/libvips → `src/image.rs` / `src/webp.rs` / `src/vp8_dec.rs` / `src/preview.rs` / `src/media.rs`
- MySQL/SQLite ORM → 自实现 `src/sqlite.rs`
- 前端直接内嵌官方构建产物

## 目录结构

```
src/
  main.rs            入口：HTTP server、后台索引、请求 catch_unwind
  api.rs             /pgapi 分发、登录、目录/媒体/搜索路由
  db.rs              数据模型与 SQLite 持久化
  sqlite.rs          自实现 SQLite 3（B-tree、溢出页、integrity_check）
  indexer.rs         目录扫描、元数据提取、目录封面继承
  search.rs          搜索（含 URL 缩短键）
  config.rs          config.json 解析与默认值（与官方对齐）
  auth.rs / bcrypt.rs / blowfish_tables.rs / crypto.rs  认证体系
  image.rs           JPEG/PNG 解码、缩放、JPEG 编码、EXIF/XMP
  webp.rs            WebP 容器 + VP8L 无损解码
  vp8_dec.rs / vp8_tables.rs   VP8 有损解码（对照 libwebp v1.6.0 校准）
  preview.rs         RAW/HEIC 内嵌预览提取、视频封面
  media.rs           缩略图缓存、ZIP 打包下载、GPX 压缩
  frontend.rs / frontend_assets.rs   内嵌 Angular 前端
  http.rs / json.rs / pack.rs        基础设施
```

## License

MIT
