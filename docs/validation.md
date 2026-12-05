# Validation / 配对验证记录

本文档记录 PMS 转换结果与 TPS 官方导出之间的配对验证。验证样本为本地
`E:\data\Test&Verify\Pinnacle\18159.1.tar`（Pinnacle 16.2，患者 18159，
IMRT 计划），官方导出来自同一归档的 `Pinnacle\IMRT\` 目录（CT 250 层 +
RTSTRUCT + RTPLAN + RTDOSE）。

## 方法

对每种对象，把 `pms convert`（或对应的 `pms pinnacle <x>` 命令）的输出与
官方 DICOM 导出逐元素比较：

- **CT**：逐层逐像素比较（250 × 512 × 512）。
- **RTSTRUCT**：逐 ROI、逐轮廓、逐点比较。
- **RTPLAN**：逐射束、逐控制点，比较累计剂量权重、机架角、铅门与 MLC 叶位。
- **RTDOSE**：逐体素比较（167 × 165 × 128）。

## 结果

| 对象 | 验证项 | 结果 |
| --- | --- | --- |
| CT | 250 层像素 | **逐像素一致**（max_diff = 0） |
| CT | 几何（PixelSpacing / IPP / IOP） | 一致（偏差 < 0.002 mm） |
| RTSTRUCT | 22 ROI 名称/顺序/轮廓 | **完全一致**（max 点偏差 0.00002 mm） |
| RTSTRUCT | FrameOfReferenceUID | 一致 |
| RTPLAN | 7 射束全部控制点 | **完全一致**（max 设备位置偏差 0.0000 mm） |
| RTPLAN | 累计剂量权重（step-and-shoot 展开） | 一致 |
| RTDOSE | 剂量网格几何 | 完全一致 |
| RTDOSE | 剂量体素 | 相关性 0.99999998，max 剂量 66.141 vs 66.141 Gy |

## 格式约定（由样本实证推导）

- 坐标：Pinnacle 内部 cm → DICOM LPS mm：`x×10, -y×10, -z×10`。
- MLC：DICOM MLCX 为 bank-major（先 X1 库 60 个再 X2 库 60 个），叶序倒置，
  A(X1) 库取负、B(X2) 库不变。
- 铅门：`X1=-左、X2=右、Y1=-下、Y2=上`（cm×10）。
- 剂量权重：Pinnacle 存增量权重，DICOM 存累计权重。
- 剂量体：`plan.Trial.binary.NNN` 为 big-endian f32（cGy/MU），
  总剂量 = `Σ(每束剂量×MU)×分次数/100`（Gy）。

## 免责声明

上述为工程配对验证，证明 PMS 输出与官方导出在数值上一致；不构成临床适用性
或任何医疗用途的认证。用于临床前需另行完成资质评估。
