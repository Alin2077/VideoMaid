# videoMag

一个管理「装满视频的文件夹」的 Windows 桌面软件：**找片子、整理片子、看片子**。

基于 Tauri v2（Rust 后端 + React / TypeScript 前端），播放用 mpv 直接嵌进主窗口。数据全部存在本地 SQLite，**不联网、不上传**。

## 功能

- **找片子**：关键词搜索（文件名 / 简介，多词 AND）、标签筛选（分类 + AND/OR）、星级多选、多种排序；左侧目录树按文件夹浏览。
- **整理片子**：标签体系（分类）、星级、简介；视频改名 / 上移一层 / **移动到任意文件夹**；文件夹新建 / 改名 / 删除；**垃圾箱**（放入后超过 15 天自动彻底删除，可还原）。
- **看片子**：mpv 嵌入播放 + 断点续播；按「内容推进量」统计观看时长（2 倍速看 10 分钟记 20 分钟，暂停 / 拖动不计）；倍速、高能点、上一集 / 下一集、独立播放窗口。
- **字幕**：在详情页给视频生成「**日语原文 + 中文翻译**」双语字幕，播放时叠在画面上（不嵌入视频）。全本地模型、可离线：
  - 转写：whisper.cpp（`ggml-small`）；翻译：CTranslate2 的 OPUS-MT（日→中）。
  - 检测到 **NVIDIA 显卡**时可启用 GPU 加速，转写约快 5 倍（首次生成会下载约 735MB 加速组件）。
  - 首次生成会下载约 545MB 模型（转写 + 翻译）到应用数据目录。
- **键盘操控**：空格播放 / 暂停，`←` / `→` 快退 / 快进（步长可选 5 / 10 / 15 / 30 / 60 秒或自定义），`F` 全屏，`Esc` 关闭播放。
- **通知**：检查更新、移动 / 改名 / 删除、字幕生成进度与结果等统一走右上角通知；内容过长可「显示全文」，每条都能「复制内容」。
- **关于 / 详情**：查看应用与 Tauri 版本、系统 / CPU / 显卡、数据库版本、项目库 / 索引库 / 日志路径、字幕组件版本与就绪状态，逐项可复制、可一键复制全部（反馈问题时直接贴）。
- **本地优先**：标签 / 星级 / 播放记录都在 `<视频文件夹>/.videomag/library.db`，最近项目列表在应用数据目录。
- **健壮性**：崩溃自愈（自动回收 mpv 进程、清理未结算的播放记录）、文件日志、前端全局错误兜底。

## 安装

到本仓库的 **Releases** 页面下载 Windows 安装包（`videoMag_x.y.z_x64-setup.exe`），双击安装即可。

软件会在**启动时自动检查更新**（有新版就提示），也可以在首页或顶栏手动「检查更新」。网络不好时，检查更新会先尝试系统代理、失败再直连。

## 从源码构建

前置：

- Rust（MSVC 工具链）
- Node.js
- WebView2 Runtime（Windows 11 自带，Windows 10 需另装）

步骤：

```bash
npm install
scripts/fetch-mpv.ps1      # 播放内核 mpv（约 123MB 第三方绿色版，不随仓库分发）
scripts/fetch-whisper.ps1  # 字幕转写器 whisper.cpp（约 3.4MB）
scripts/build-python.ps1   # 可重定位 Python 运行时 + CTranslate2/SentencePiece（翻译用）
npm run tauri dev          # 开发
npm run tauri build        # 打包安装包
```

三者都会下载固定版本并校验 SHA256，产物落在 `.tools/`（已 gitignore）。

## 依赖说明

- **mpv**：播放内核，Windows 绿色版。体积大且是第三方二进制，**不随仓库分发**；由 `scripts/fetch-mpv.ps1` 下载到 `.tools/mpv/`。它同时负责给字幕流水线**抽取音频**（因此不需要 ffmpeg）。
- **whisper.cpp**：语音转写。CPU 版随安装包分发（约 3.4MB）；检测到 NVIDIA 显卡后，首次生成字幕会另行下载 CUDA 版运行库（约 1.25GB，放应用数据目录）。
- **Python + CTranslate2**：本地翻译运行时，随安装包分发（约 200MB，已裁剪）。翻译模型与转写模型在首次生成字幕时下载到应用数据目录。
- **模型**：`ggml-small`（转写，约 465MB）、OPUS-MT ja-zh（翻译，约 80MB）。

## 技术栈

Tauri v2 · Rust · React 19 · TypeScript · Vite · SQLite（rusqlite）· mpv（IPC 嵌入）· whisper.cpp（ASR）· CTranslate2 + SentencePiece（翻译）

## License

[MIT](LICENSE)
