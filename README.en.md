<h1 align="center">ClickSync Mouse Tester</h1>

<p align="center"><strong>English</strong> · <a href="README.md">简体中文</a></p>

<p align="center">
  <strong>Interactive charts for mouse performance analysis.</strong><br>
  Explore trajectories, X/Y counts, velocity, and report timing. Compare mice and recordings, test report rates, match sensitivity, calibrate angles, and inspect buttons, wheels, and keys.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-rewrite-DEA584?style=flat-square" alt="Rust rewrite">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License"></a>
</p>

<p align="center">
  <a href="https://github.com/Nuitfanee/ClickSyncMouseTester/releases">Download</a> ·
  <a href="#features">Features</a> ·
  <a href="#getting-started">Getting Started</a>
</p>

A Windows mouse testing and analysis tool inspired by [MouseTester](https://github.com/microe1/MouseTester).
**Fully rewritten in Rust starting with v0.8.0**, with a GPUI interface, Direct3D 11 charts, and Windows Raw Input capture.

![Mouse performance analysis: trajectory, report intervals, and X/Y counts](UI/UI5.png)

## Features

| Feature | What you can do |
| --- | --- |
| **Mouse performance charts** | Record trajectories, X/Y counts, velocity, report intervals, and frequency. Test one mouse or compare two, pan and zoom, and inspect statistics for a selected time range |
| **Recording comparison** | Import and export full recordings as JSON, and overlay saved data for comparison |
| **Report rate testing** | View the live motion report rate, peak tier, empty-packet ratio, and a 3-second history |
| **Sensitivity matching** | Move two mice together to calculate the target mouse's recommended DPI and match the source mouse's translational sensitivity |
| **Angle calibration** | Analyze natural horizontal swipes for mean correction angle, left/right difference, and stroke variation; copy the result |
| **Button, wheel, and key detection** | Inspect press/release counts, double clicks, press intervals, and hold durations for five mouse buttons; test scrolling and a custom key |
| **Interface** | Switch between English and Simplified Chinese, and between dark and light themes |

## Screenshots

<details open>
<summary>View navigation, report rate testing, performance setup, angle calibration, and key detection</summary>

**Navigation**

![Feature navigation](UI/UI1.png)

**Report rate: setup and results**

![Report rate test setup](UI/UI2.png)
![Report rate test results](UI/UI3.png)

**Performance setup**

![Single-mouse and dual-mouse performance setup](UI/UI4.png)

**Angle calibration**

![Natural horizontal swipe angle calibration](UI/UI6.png)

**Key detection**

![Mouse button, wheel, and custom key detection](UI/UI7.png)

</details>

## Getting Started

### Launch

On **Windows x64**, download the `.exe` from [Releases](https://github.com/Nuitfanee/ClickSyncMouseTester/releases) and double-click it. Connect your mouse and choose a tool from the top-left menu. Use the top-right controls to switch language and theme. Keep ClickSync in the foreground while testing.

[English user guide](docs/user-guide.md) · [简体中文使用手册](docs/user-guide.zh-CN.md)

<details>
<summary>Run from source</summary>

Install rustup, the Visual Studio Build Tools C++ toolchain, and the Windows SDK. From the repository root, run:

```pwsh
cargo run --release -p clicksync-app --bin clicksync-app --locked
```

The Rust toolchain is pinned in `rust-toolchain.toml`.

</details>

### Mouse Performance Charts

In **Mouse Performance**, choose **Single mouse** or **Compare two mice**, select the devices, and enter their current driver DPI. Choose **Trajectory overview**, then **Open charts**. Press `S` or click an empty plot to record. Press `S`, press `Esc`, or right-click to pause, then click a plot title for details. Save the full recording as JSON through **Import & export**. To open an existing recording, import it from setup without connecting a mouse.

[Record a movement and read the plots](docs/user-guide.md#quick-start) · [Save and compare recordings](docs/user-guide.md#recordings)

### Report Rate Testing

In **Report Rate**, select a mouse, choose **Start test**, and keep moving for a few seconds. The large Hz figure shows the recent motion report rate. Peak tier shows a rate the mouse sustained earlier in the test. Empty packets were received; they are not lost packets. Press `Esc` or right-click to pause.

[Read the rate, peak and empty-packet share](docs/user-guide.md#report-rate)

### Sensitivity Matching

In **Sensitivity Match**, bind the reference and target mice and enter the target's current DPI. Start the measurement, wait for the prompt, then move both mice about **10 cm to the right** without rotating them. Apply the recommended DPI in the target mouse's driver.

[Bind, measure and verify](docs/user-guide.md#sensitivity-match)

### Angle Calibration

For the first measurement, set driver rotation to zero, turn off angle snapping and keep DPI fixed. In **Angle Calibration**, click the measurement area and sweep left and right with your usual grip until the mean correction appears. After applying it in the driver, measure again with the new angle still enabled.

[Read the correction and check repeatability](docs/user-guide.md#angle-calibration)

### Button, Wheel, and Key Detection

Open **Key Detection** to test mouse buttons or the wheel. To test a keyboard key, click **Choose key** and press and release that key once to select it. Subsequent presses and releases count toward its statistics.

[Check double clicks and wheel direction](docs/user-guide.md#key-detection)

## License

Licensed under the [MIT License](LICENSE). Third-party dependencies and fonts retain their respective licenses.
