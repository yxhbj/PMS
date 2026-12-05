# PMS — Planning Management System

> 放疗治疗计划资料的解析、DICOM RT 转换与 DVH 提取工具。
>
> A focused, open-source tool for parsing treatment-plan data, converting it to
> standard DICOM RT (CT / RTSTRUCT / RTPLAN / RTDOSE), and extracting
> dose-volume histograms (DVH).

PMS 是 PMS 的裁剪与重建版本：**只保留「解析 + 转换 + DVH 提取」**，去掉了
备份/恢复等平台功能，并对 PMS 中移植自 Pinnacle 的 Cliff 解析与
BEV/DRR/DVH 计算技术进行**独立重写**，不复制其实现。

## Positioning / 定位

- **解析**：读取 TPS（计划源）数据，产出厂商中立的中性模型。
- **转换**：把中性模型写为标准 DICOM RT（CT / RTSTRUCT / RTPLAN / RTDOSE）。
- **提取 DVH**：从剂量网格 + ROI 轮廓计算差分/累计 DVH 曲线与常用剂量指标。

### Scope / 范围

- 除 Pinnacle 外的 TPS reader（RayStation / Monaco / TOMO / Eclipse / TaiChi /
  Venus）**迁移保持原实现不变**。
- Pinnacle **只支持本地数据源**：本地 `.tar` 归档或裸患者文件夹；**不连接
  服务器**（去掉 SSH/FTP/Postgres 采集）。
- 转换交互（GUI 阶段）**仅保留「选择数据源 → 转换」**，去除筛选等复杂功能。
- 不提供备份/恢复功能。

## Repository layout / 目录结构

```text
rust/                Rust workspace（后端算法与转换编排）
  common/            厂商中立领域模型（patient / geometry / rtplan_input）
  dicom/             DICOM CT/RTSTRUCT/RTPLAN/RTDOSE/REG 写出器
  dvh/               DVH 提取（剂量网格 + ROI 轮廓 → 曲线 + 指标）
  archive/           源 ZIP 成员命名归一化（TPS reader 共用）
  pinnacle/          Pinnacle（Cliff）clean-room 解析：图像集 + 计划 + 剂量
  raystation/        RayStation 源解析（迁移，保持不变）
  monaco/            Monaco 源解析（迁移，保持不变）
  tomo/              TomoTherapy 源解析（迁移，保持不变）
  eclipse/           Eclipse SQL 快照源解析（迁移，保持不变）
  taichi/            TaiChiPro 源解析（迁移，保持不变）
  venusx/            VenusX 源解析（迁移，保持不变）
  cli/               pms 命令行入口
  node-addon/        N-API 插件（Rust 内核 → Node 调用，过渡期）
app/                 Vue 3 + Ant Design Vue 前端 + Node 服务层
  src/               Vue 源码（App.vue / main.js / lib/*）
  src/lib/           纯 Node.js 移植（无依赖 ESM，逐步替代 Rust 内核）
  server/            Node 服务入口（server.js）
  test/              Node 测试
test/                Rust 测试夹具（Eclipse 快照等）
```

依赖方向（硬规则）：

```
common         ← 所有其它 crate 的底层模型
dicom    → common
dvh      → （独立，不依赖 DICOM 写出）
archive  → （独立，TPS reader 共用）
pinnacle → （独立 reader，不依赖 DICOM 写出）
{raystation,monaco,tomo,eclipse,taichi,venusx} → common / archive
cli      → dvh / pinnacle / dicom
node-addon → dvh（过渡期）
```

`dvh` 只消费"剂量网格 + ROI 轮廓"这一中性输入，不绑定任何 TPS reader，
因此可以先于 reader 独立交付与验证。

## Build & test / 构建与测试

```bash
# Rust（在 rust/ 目录下，产物写入根目录 target/）
cd rust
cargo build --workspace   # 编译 Rust 库与 node-addon
cargo test --workspace

# Node / 前端（在 app/ 目录下）
cd app
npm install
npm run build      # 构建 Vue 前端到 app/dist
npm test           # 运行纯 Node 移植的测试
npm start          # 启动服务（唯一入口，无 exe）
```

> ⚠️ 不再提供 `pms` 命令行二进制（不产生 exe）。下文各章节中的 `pms ...`
> 命令对应 Rust `cli` 库的能力，实际交互入口为 `npm start`（浏览器 GUI，
> 通过 `node-addon` 调用 Rust 内核）。

## DVH extraction / DVH 提取

输入为 JSON，结构如下（`values` 为按行主序存储、已缩放为声明单位的剂量值）：

```json
{
  "grid": {
    "size": [10, 10, 4],
    "spacing": [1.0, 1.0, 2.5],
    "origin": [0.0, 0.0, 0.0],
    "column_direction": [1.0, 0.0, 0.0],
    "row_direction": [0.0, 1.0, 0.0],
    "slice_direction": [0.0, 0.0, 1.0],
    "dose_unit": "Gy",
    "values": [ 0.0, 0.0, "... 共 size[0]*size[1]*size[2] 个" ]
  },
  "rois": [
    {
      "name": "PTV",
      "number": 1,
      "contours": [
        { "points": [ [0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 5.0, 0.0], [0.0, 5.0, 0.0] ] }
      ]
    }
  ],
  "params": { "bin_count": 200, "min_dose": null, "max_dose": null, "eud_a": 1.0 }
}
```

运行：

```bash
# 输出完整结果（曲线 + 指标）为 JSON
pms dvh extract --input plan.json --format json --out dvh.json

# 输出累计 DVH 曲线为 CSV（roi_number,roi_name,dose,volume_fraction）
pms dvh extract --input plan.json --format csv --out dvh.csv
```

仓库内有一个可运行的示例：[rust/examples/dvh-sample.json](rust/examples/dvh-sample.json)。

## Pinnacle CT conversion / Pinnacle CT 转换

PMS 只读取**本地** Pinnacle 数据（`.tar` 归档或裸患者文件夹），不连接服务器。

一次性把整个计划（CT + RTSTRUCT + RTPLAN + RTDOSE）转为 DICOM RT：

```bash
pms convert --input <patient-dir|archive.tar> --output <outdir> --plan 0
```

或分步转换：

```bash
# 裸患者文件夹（含 ImageSet_0.header / ImageSet_0.img）
pms pinnacle ct --input <patient-dir> --output <outdir>

# .tar 归档（自动解包到临时目录）
pms pinnacle ct --input <archive.tar> --output <outdir>
```

该命令解析 `ImageSet_*.header`（几何）、`ImageSet_*.ImageInfo`（精确层位置）
与 `ImageSet_*.img`（像素体数据），按 DICOM LPS 坐标写出 CT 序列。

将计划的 ROI 轮廓与点转为 DICOM RTSTRUCT：

```bash
pms pinnacle rtstruct --input <patient-dir> --output rtstruct.dcm --plan 0
```

将计划（射束、控制点、处方）转为 DICOM RTPLAN：

```bash
pms pinnacle rtplan --input <patient-dir> --output rtplan.dcm --plan 0
```

将计划的总剂量转为 DICOM RTDOSE：

```bash
pms pinnacle rtdose --input <patient-dir> --output rtdose.dcm --plan 0
```

`rtdose` 解析 `plan.Trial` 中的剂量网格参数（体素/尺寸/原点）与每束
`plan.Trial.binary.*` 剂量体（big-endian f32，cGy/MU），按 `Σ(剂量×MU)×
分次数` 累加为总剂量并写出 RTDOSE。

## DRR / 数字重建影像

从 CT 序列生成数字重建影像（DRR，16-bit PGM）：

```bash
pms drr --input <CT 目录> --output drr.pgm --gantry 90 --width 256 --height 256
```

DRR 由 `drr` crate 独立实现（射线投射 + 三线性插值，IEC 旋转矩阵），
不复制 PMS 的 viewer 实现。

## BEV / 束眼视图

从 RTPLAN 提取射束的束眼视图孔径（铅门 + MLC 叶矩形）：

```bash
pms bev --input rtplan.dcm --beam 1
```

BEV 由 `bev` crate 独立实现（bank-major MLC 拆分 + 铅门/MLC 投影），
不复制 PMS 的 viewer 实现。

DVH 算法遵循 ICRU 83 / TG-166 标准定义：ROI 轮廓栅格化到剂量网格（奇偶
扫描线，保留嵌套孔洞），每个体素按其体积计入所属剂量 bin，累计曲线为
"接受 ≥ 某剂量的体积分数"。实现完全独立，不复用任何厂商派生的 viewer 代码。

也可直接从转换出的 DICOM（RTDOSE + RTSTRUCT）提取 DVH：

```bash
# 全部 ROI
pms dvh from-dicom --dose rtdose.dcm --structure rtstruct.dcm

# 指定 ROI
pms dvh from-dicom --dose rtdose.dcm --structure rtstruct.dcm --roi GTV --roi "Spinal Cord" --format csv --out dvh.csv
```

## Roadmap / 路线图

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| P0 | 仓库 + workspace + CI | ✅ |
| P1 | `common` / `dicom` 复用落地 | ✅ |
| P2 | `dvh` 独立 DVH 提取 | ✅ |
| P3 | Pinnacle Cliff 解析（clean-room 重写，仅本地） | ✅ CT + RTSTRUCT + RTPLAN + RTDOSE 已实现并验证 |
| P4 | `pms convert`：TPS → DICOM RT 主链 | ✅ Pinnacle 全链路 |
| P5 | 其余 TPS reader（迁移保持不变） | ✅ 6 reader 已迁移 |
| P6 | BEV / DRR / GUI（独立重实现） | 🔶 DRR + BEV 已实现 |

详见 [ROADMAP.md](ROADMAP.md)。

## License / 许可

Apache-2.0。详见 [LICENSE](LICENSE)。

## Disclaimer / 免责声明

本项目为工程工具，不提供医疗诊断或临床治疗决策依据。用于临床前请自行完成
验证与资质评估。
