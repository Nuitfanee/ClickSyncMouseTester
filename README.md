<h1 align="center">ClickSync Mouse Tester</h1>

<p align="center"><strong>简体中文</strong> · <a href="README.en.md">English</a></p>

<p align="center">
  <strong>视频教程：</strong><a href="https://www.bilibili.com/video/BV1hGkvzgEWG">ClickSyncMouseTester v0.8.2 软件介绍与使用说明</a>
</p>

<p align="center">
  <strong>以交互图表解析鼠标轨迹、位移、速度与报告时序。</strong><br>
  支持双鼠标及历史数据对比，集成回报率测试、灵敏度匹配、角度校准，以及鼠标按键、滚轮与自定义键检测。
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-rewrite-DEA584?style=flat-square" alt="Rust 重写">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License"></a>
</p>

<p align="center">
  <a href="https://github.com/Nuitfanee/ClickSyncMouseTester/releases">下载</a> ·
  <a href="#功能">功能</a> ·
  <a href="#如何使用">如何使用</a>
</p>

受到 [MouseTester](https://github.com/microe1/MouseTester) 启发的 Windows 鼠标测试与分析工具。
**自 v0.8.0 起，已完成 Rust 重写**，使用 GPUI 构建界面、Direct3D 11 绘制图表，通过 Windows Raw Input 采集输入。

![鼠标性能分析：轨迹、报告时间间隔与 X/Y 位移](UI/UI5.png)

## 功能

| 功能 | 能做什么 |
| --- | --- |
| **鼠标性能图表** | 记录轨迹、X/Y 位移、速度、报告间隔与频率；支持单鼠标采集、双鼠标对比、图表平移缩放与选定时间范围统计 |
| **记录对比** | 以 JSON 导入、导出完整记录，叠加历史数据进行对比 |
| **回报率测试** | 查看实时运动报告率、峰值档位、空包率和最近 3 秒曲线 |
| **灵敏度匹配** | 同步移动两只鼠标，计算目标鼠标的推荐 DPI，匹配原鼠标的平移灵敏度 |
| **角度校准** | 分析自然横扫，给出平均补偿角、左右差和笔间波动，支持复制结果 |
| **按键、滚轮与自定义键检测** | 查看五个鼠标按键的按下/抬起计数、双击、按压间隔和持续时间；支持滚轮及自定义键检测 |
| **界面** | 支持英文、简体中文，以及深色、浅色主题 |

## 界面预览

<details open>
<summary>展开查看导航、回报率、性能配置、角度校准与按键检测</summary>

**导航**

![功能导航](UI/UI1.png)

**回报率：准备与测试结果**

![回报率测试准备](UI/UI2.png)
![回报率测试结果](UI/UI3.png)

**性能测试配置**

![单鼠标与双鼠标性能测试配置](UI/UI4.png)

**角度校准**

![自然横扫角度校准](UI/UI6.png)

**按键检测**

![鼠标按键、滚轮与自定义键检测](UI/UI7.png)

</details>

## 如何使用

### 启动

在 **Windows x64** 上，从 [Releases](https://github.com/Nuitfanee/ClickSyncMouseTester/releases) 下载 `.exe` 并双击运行。连接鼠标，从左上角菜单选择工具；右上角可切换语言和主题。测试时让 ClickSync 窗口保持在前台。

[简体中文使用手册](docs/user-guide.zh-CN.md) · [English user guide](docs/user-guide.md)

<details>
<summary>从源码运行</summary>

安装 rustup、Visual Studio Build Tools 的 C++ 工具链及 Windows SDK，在仓库根目录执行：

```pwsh
cargo run --release -p clicksync-app --bin clicksync-app --locked
```

Rust 版本由 `rust-toolchain.toml` 固定。

</details>

### 鼠标性能图表

在**鼠标性能分析**中选择单鼠标或双鼠标对比，选中设备并填写驱动当前的 DPI。选择**轨迹总览**，点**进入图表**，按 `S` 或点击空绘图区开始录制。按 `S`、`Esc` 或右键暂停，再点图表标题查看报告详情。需要保留记录时，从**数据导入与导出**保存完整 JSON。已有记录也可直接从配置页导入，不必连接鼠标。

[录制与读图](docs/user-guide.zh-CN.md#quick-start) · [保存和比较记录](docs/user-guide.zh-CN.md#recordings)

### 回报率测试

进入**回报率检测**，选中鼠标，点**开始测试**并持续移动几秒。大号 Hz 是近期的运动报告率，峰值档位是本轮曾持续达到的档位；空包率不等于丢包率。按 `Esc` 或右键暂停。

[怎样读取回报率](docs/user-guide.zh-CN.md#report-rate)

### 灵敏度匹配

在**鼠标灵敏度复制**中分别绑定旧鼠标和目标鼠标，填写目标鼠标当前的 DPI。开始测量后按提示将两只鼠标并排向右平移约 **10 cm**，保持同向、不转动。测量结束后，在目标鼠标的驱动中应用推荐 DPI。

[绑定设备与复测](docs/user-guide.zh-CN.md#sensitivity-match)

### 角度校准

初测时把驱动里的旋转角归零，关闭角度吸附并保持 DPI 不变。在**传感器角度校准**中点击测量区，按平常握姿左右横扫，直到显示平均补偿角。应用后保留驱动里的新角度，再测剩余偏角。

[怎样判断补偿角](docs/user-guide.zh-CN.md#angle-calibration)

### 按键、滚轮与自定义键检测

打开**按键双击检测**即可测试鼠标按键或滚轮。测试键盘时先点**选择按键**，按放一次来选定要测的键，后续按下和抬起才计入统计。

[怎样检查连击和滚轮反向](docs/user-guide.zh-CN.md#key-detection)

## 开源协议

本项目采用 [MIT License](LICENSE)。第三方依赖及字体遵循各自的许可证。
