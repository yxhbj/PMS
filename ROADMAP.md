# PMS Roadmap

PMS 从 PMS 裁剪而来，保留「解析 + 转换 + DVH 提取」，并对其中的
Pinnacle Cliff 解析与 BEV/DRR/DVH 计算进行独立重写。

## 已完成（P0–P2 + P3 部分）

- **P0**：Cargo workspace、CI（fmt / clippy / test）。
- **P1**：`pms-core`（领域模型）与 `pms-dicom`（DICOM 写出器）从 PMS 的
  厂商中立部分迁移并更名，去除 Pinnacle reader 与备份相关依赖。
- **P2**：`pms-dvh` 独立实现 DVH 提取（标准 ICRU 83 / TG-166 定义），
  `pms-cli dvh extract` 可运行。
- **P3（Pinnacle 全链路已实现）**：`pms-pinnacle` clean-room reader 已实现
  `ImageSet_*`（CT）、`plan.roi`/`plan.Points`（RTSTRUCT）、
  `plan.Trial`/`plan.Pinnacle.Machines`（RTPLAN）、`plan.Trial.binary.*`
  （RTDOSE）解析与写出。已用真实样本（18159.1.tar）与官方导出配对验证：
  250 层 CT 逐像素一致、22 个 ROI 轮廓一致（max 点偏差 0.00002 mm）、
  7 个射束的全部控制点/累计剂量权重/铅门/MLC 一致（max 偏差 0.0000 mm）、
  RTDOSE 剂量相关性 0.99999998（max 剂量 66.141 vs 66.141 Gy）。

## 待实现

### P3 — Pinnacle Cliff 解析（clean-room 重写，仅本地）

- 依据公开格式资料重新整理 Cliff 文件格式，**不复用** `pinnreader` 源码。
- **只支持本地数据源**：本地 `.tar` 归档或裸患者文件夹（Patients 目录）；
  **不连接服务器**（去掉 SSH/FTP/Postgres 采集路径）。
- ✅ 已完成：图像集（`ImageSet_*.header` / `.ImageInfo` / `.img`）解析与
  规划 CT 写出（`pms pinnacle ct`）；`plan.roi`（RTSTRUCT 轮廓）与
  `plan.Points`（点）解析与 RTSTRUCT 写出（`pms pinnacle rtstruct`）；
  `plan.Trial`（射束/控制点/处方）与 `plan.Pinnacle.Machines`（机器几何）
  解析与 RTPLAN 写出（`pms pinnacle rtplan`）；`plan.Trial.binary.*`
  （每束剂量体）解析与 RTDOSE 写出（`pms pinnacle rtdose`）。
- Pinnacle 本地数据源（tar / 裸患者文件夹）的 CT / RTSTRUCT / RTPLAN /
  RTDOSE 全链路已用真实样本与官方导出配对验证。
- 验收：以脱敏/授权样本做配对验证，DICOM 输出的几何、HU、MU、控制点与
  官方导出逐项对比。验证记录见 [docs/validation.md](docs/validation.md)。

### P4 — `pms convert` 主链

- ✅ 已完成：`pms convert --input <dir|tar> --output <dir>` 一次产出
  CT / RTSTRUCT / RTPLAN / RTDOSE（Pinnacle 本地数据源全链路）。

### P5 — 其余 TPS reader（迁移，保持不变）

- ✅ 已完成：RayStation / Monaco / TOMO / Eclipse / TaiChi / Venus 六个
  reader 从 PMS 迁移为 `pms-raystation` / `pms-monaco` / `pms-tomo` /
  `pms-eclipse` / `pms-taichi` / `pms-venusx`，依赖 `pms-core` / `pms-zip`，
  逻辑保持不变（含原测试套件）。
- ✅ 已完成：`pms-validate`（DICOM RT 输出校验 + PHI 匿名化）独立重实现，
  作为转换编排层的依赖基础。
- ✅ 已完成：`pms-convert` 迁移并剥离 Pinnacle 专用代码——删除 8 个
  `pinnacle_*.rs` 模块与 `manifest.rs` / `plan_geometry.rs`（Cliff 解析），
  从 `export_context.rs` 移除 `PinnaclePatientContext` 层级与辅助函数，
  精简 `dose.rs` / `options.rs` / `lib.rs`，保留其余 TPS 编排
  （149 个测试通过，clippy / fmt 全绿）。
- ✅ 已完成：`pms-cli convert-tps` 命令接入 `pms-convert`，按
  `--tps eclipse|monaco|tomo|taichi|venusx|raystation` 选择数据源转换
  （简化的转换入口，无筛选/服务器）。支持 `.zip` 源自动解包，TaiChi 自动
  定位患者目录并自动发现/列出源模型（`--plan-id` 或单模型自动选择），
  并内置共享 Temp 目录不可写时的进程级 TMP/TEMP 回退。
  已用真实样本端到端验证：TOMO（622 个 DICOM，status=success）、
  TaiChi（115 个 DICOM，从 zip 自动解包 + 模型选择）、
  RayStation（121 个 DICOM：107 CT + 5 RTSTRUCT + 5 RTPLAN + 4 RTDOSE，
  从 .rsbak 按计划多步编排）。
- ⏳ 待实现：Eclipse / Monaco / VenusX 的原始源格式接入——测试数据中它们
  是官方 DICOM 基线或 `.bak` 容器，未提供可转换的 snapshot+FileData /
  原生计划文件等源。

### P6（进行中）— 浏览与图形界面

- ✅ 已完成：DRR 独立重实现（`pms-drr`：CT 体读入 + 射线投射 + 三线性插值）；
  BEV 独立重实现（`pms-bev`：RTPLAN 铅门/MLC 孔径投影）。DRR 作为 BEV 的
  背景：`pms bev --ct <dir> --output <png>` 在射束机架/准直器/治疗床角度与
  等中心处计算 DRR，并把铅门/MLC 孔径叠加其上。
- ✅ 已完成：单二进制浏览器 GUI——`pms serve` 内嵌构建好的 Vue 前端
  （`app/`，Vue 3 + Ant Design Vue），提供转换**任务队列**（添加任务自动
  排队、状态/日志流式更新）+ 简化添加表单（只选数据源/TPS/输出）+ 结果
  查看器（CT 二维切片 + 剂量颜色叠加 + 轮廓叠加、DVH 曲线、BEV 含 DRR
  背景与孔径叠加）。`pms serve` 即可在浏览器打开使用，无需 Electron。
- ✅ 已完成：添加任务表单的本地文件夹/文件选择器——数据源带「浏览文件」与
  「选文件夹」按钮，输出目录带「浏览」按钮；均调用操作系统原生对话框
  （Windows 的 IFileDialog 文件/文件夹选择器，经 `rfd` crate），选择后自动
  回填对应输入框。
- ✅ 已完成：添加任务表单按 TPS 类型动态显示源路径——先选 TPS，再按类型显示
  所需输入：Eclipse 为「数据库路径 + 数据路径」两个文件夹；RayStation 为
  单个 `.rsbak` 文件或包含 `.rsbak` 的文件夹（递归自动搜索全部备份并逐个
  转换）；Monaco/TOMO/VenusX 为单个目录；Pinnacle/TaiChi 支持文件或文件夹。
  Eclipse 的 `--data`（FileData 根目录）覆盖快照声明的根目录。
- ⏳ 待实现：PMS 完整医学影像查看器的 3D / 等剂量线 / 剂量云等高级视图
  （`DicomViewer.vue` 约 8900 行，需移植其原生查看器 handler）。

## 明确不做

- 备份 / 恢复 / 机器资源管理（PMS 的平台功能）。
- Pinnacle 服务器连接（SSH/FTP/Postgres 采集）。
- 直接复制 PMS 中移植自 Pinnacle 的 Cliff 解析与 BEV/DRR/DVH 计算技术；
  这些能力在 PMS 中全部重新实现。

## 分发与代码签名

- 目标：**纯 Node.js 实现**，不产生自有 exe、不依赖原生 addon。用户用官方
  签名的 `node.exe` 运行，因此**无需代码签名**（SmartScreen 只对“下载后启动
  的未签名 exe”弹提示）。
- 过渡期：Rust 算法以 **N-API addon**（`pms-napi` → `pms_napi.node`，cdylib，
  非 exe）形式供 Node 调用，保证在纯 JS 端口完成前系统可运行。
- 不再以 `pms.exe`/CLI 作为交付入口；入口统一为 `node server.js`。

## Node.js 移植（进行中）

- `pms-ts/`：无依赖的 ESM 端口，`node --test` 跑测试。
- ✅ 已完成：`pms-dvh` → `src/dvh/`（剂量网格几何、奇偶扫描线轮廓栅格化、
  DVH 曲线与 D98/D95/D50/D2/EUD，7/7 测试与 Rust 一致）。
- ⏳ 待移植（按依赖顺序）：
  1. DICOM 读写（CT/RTSTRUCT/RTPLAN/RTDOSE 对象编码）——其余模块的地基；
  2. Pinnacle Cliff 解析（tar / 患者目录 → CT/RS/RT/DR 中间结构）；
  3. BEV / DRR 计算、CT 切片渲染（含剂量着色 + 轮廓叠加）；
  4. 其它 TPS 读取（Eclipse/Monaco/TOMO/TaiChi/VenusX/RayStation 编排）。
- 每移植一个模块：用 Rust 版本输出做对拍，并保留同语义测试。

