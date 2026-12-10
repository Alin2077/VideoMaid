# videoMag

一个管理「装满视频的文件夹」的 Windows 桌面软件：**找片子、整理片子、看片子**。

基于 Tauri v2（Rust 后端 + React / TypeScript 前端），播放用 mpv 直接嵌进主窗口。数据全部存在本地 SQLite，不联网、不上传。

## 功能

- **找片子**：关键词搜索（文件名 / 简介，多词 AND）、标签筛选（分类 + AND/OR）、星级多选、多种排序；左侧目录树按文件夹浏览。
- **整理片子**：标签体系（分类）、星级、简介；视频改名 / 上移一层；文件夹新建 / 改名 / 删除；**垃圾箱**（放入后超过 15 天自动彻底删除，可还原）。
- **看片子**：mpv 嵌入播放 + 断点续播；按「内容推进量」统计观看时长（2 倍速看 10 分钟记 20 分钟，暂停 / 拖动不计）；倍速、高能点、上一集 / 下一集、独立播放窗口。
- **本地优先**：标签 / 星级 / 播放记录都在 `<视频文件夹>/.videomag/library.db`，最近项目列表在应用数据目录。
- **健壮性**：崩溃自愈（自动回收 mpv 进程、清理未结算的播放记录）、文件日志、前端全局错误兜底。

## 安装

到本仓库的 **Releases** 页面下载 Windows 安装包（`videoMag_x.y.z_x64-setup.exe`），双击安装即可。

软件会在**启动时自动检查更新**（有新版就提示），也可以在顶栏手动「检查更新」。

## 从源码构建

前置：

- Rust（MSVC 工具链）
- Node.js
- WebView2 Runtime（Windows 11 自带，Windows 10 需另装）

步骤：

```bash
npm install
scripts/fetch-mpv.ps1   # 准备 mpv（约 123MB 第三方绿色版，不随仓库分发）
npm run tauri dev       # 开发
npm run tauri build     # 打包安装包
```

## mpv 依赖

播放内核是 [mpv](https://mpv.io/) 的 Windows 绿色版。它体积大（约 123MB）且是第三方二进制，**不随仓库分发**；本地构建和 CI 都通过 `scripts/fetch-mpv.ps1` 下载固定版本、校验 SHA256 后解压到 `.tools/mpv/`。

## 技术栈

Tauri v2 · Rust · React 19 · TypeScript · Vite · SQLite（rusqlite）· mpv（IPC 嵌入）

## License

[MIT](LICENSE)
