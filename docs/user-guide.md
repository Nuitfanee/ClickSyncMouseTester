# ClickSync Mouse Tester User Guide

**English** · [简体中文](user-guide.zh-CN.md) · [English README](../README.en.md)

<a id="user-guide"></a>

ClickSync is a **Windows mouse toolbox**. For a quick check after changing your mouse's report-rate setting, start with [Report Rate](#report-rate). For a closer look at a swipe, open [Mouse Performance](#performance-workspace), the main analysis tool: it lets you inspect each report's movement and timing. The other tools help you match two mice, find a rotation setting for your natural grip, and check buttons, wheels and keys.

Mouse input travels over a cable or wireless link, through the driver, and into Windows Raw Input. In Mouse Performance, each timestamp marks when ClickSync's capture thread starts handling a report from the selected mouse. The charts are calculated and drawn separately to reduce interference with that timing. The result reflects the mouse, the connection, the driver and when Windows schedules the application to run. That gives you a view of the input conditions everyday applications and games share, up to the point where an application receives the input.

<details>
<summary>What does “Raw Input” mean? Is it the lowest layer?</summary>

Raw Input is a low-level Win32 interface for desktop applications, not the lowest layer of the system. By the time ClickSync receives a `WM_INPUT` message from a typical mouse, Windows' kernel-mode HID and mouse drivers have already processed the device report. ClickSync can tell which mouse sent it and read its relative X/Y movement in counts. Changing Windows pointer speed changes how the desktop cursor moves, not how many counts this interface reports. It doesn't expose USB bus transactions or the instant the sensor sampled the surface.

Microsoft documentation: [Raw Input overview](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input), [HID mouse drivers](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/keyboard-and-mouse-hid-client-drivers), [relative mouse movement and pointer speed](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawmouse).

</details>

<a id="preparation"></a>
<a id="shortcuts-settings"></a>

## Start here

On **Windows x64**, download the `.exe` from [Releases](https://github.com/Nuitfanee/ClickSyncMouseTester/releases), double-click it, and connect your mouse. Open the menu at the top left and choose by what you want to find out:

| What do you want to find out? | Choose |
| --- | --- |
| Does the mouse reach its configured report rate while I'm moving it? | [Report Rate](#report-rate) |
| What DPI should I set on a second mouse so it moves like the first? | [Sensitivity Match](#sensitivity-match) |
| Where did the mouse move, and how evenly did its reports arrive? | [Mouse Performance](#performance-workspace) |
| What rotation setting would bring my natural swipe closer to horizontal? | [Angle Calibration](#angle-calibration) |
| Did one press register twice, or did my wheel report the opposite direction? | [Key Detection](#key-detection) |

Use the top-right controls for language and theme. ClickSync saves those choices, DPI entries and button thresholds in `%LOCALAPPDATA%\ClickSync\settings.json`. On startup it also restores your Mouse Performance layout, mouse-comparison mode, time basis, monitor choices and [saved plot settings](#chart-layers). To keep a recording, export it from Mouse Performance.

<details>
<summary>Run from source</summary>

Install rustup, the Visual Studio Build Tools C++ toolchain and the Windows SDK. From the repository root, run:

```pwsh
cargo run --release -p clicksync-app --bin clicksync-app --locked
```

The required Rust toolchain is pinned in `rust-toolchain.toml`.

</details>

<a id="compare-tests"></a>

### How can I compare two mice or two setups?

Start with one question: *Does the difference follow the mouse, the USB port, or the computer?* The answer determines what to change and what to keep the same.

| What changes? | What to keep the same |
| --- | --- |
| **The mouse** | For consecutive tests, use the same PC, USB port and connection type; use the same cable where compatible. Use the same part of the mousepad and keep the receiver position and distance comparable for wireless mice. Match or write down each mouse's DPI and configured report rate. |
| **The connection or environment** | Keep the mouse, its DPI, its configured report rate and the movement the same. Change one item, such as the USB port, cable or receiver position. To compare two PCs, take the same mouse and connection accessories to both. A difference then describes the two setups as a whole; it doesn't identify a particular component as the cause. |

Use the same kind of movement for about the same time in each run. Repeat each condition several times. A difference that recurs across runs tells you more than one extreme value. In **Report Rate**, compare the sustained live readings during motion. In **Mouse Performance**, [export the runs and overlay them](#recordings), choose comparable stretches of continuous movement, and compare interval distributions and P99. Averages can be nearly identical even when one setup shows more long waits.

<a id="report-rate"></a>

## Report Rate: check the rate while moving

Select a mouse, click **START TEST**, and move it continuously in circles or broad sweeps for a few seconds. Watch the large **Hz** number and the last **three seconds** of history. Press `Esc` or right-click to pause and freeze the display; **RESUME TEST** continues it. Choose **End & clear** when you want a fresh measurement.

| Readout | How to use it |
| --- | --- |
| **Hz** | The recent rate of reports that actually contain movement. If the mouse is set to 1000 Hz and the reading stays near 1000 during a sweep, you're seeing about 1000 motion reports per second in those conditions. When you stop, the reading falls as the last movement leaves the window. |
| **PEAK TIER** | A higher rate the mouse sustained earlier in this test. A 1000 Hz peak and a lower live reading tell you it reached that level, not that it maintained it throughout the run. |
| **EMPTY PACKETS** | The percentage of received reports with zero movement on both axes. Those reports can still contain a button or wheel action. An empty report was received; it isn't a lost report. |

`--` means a reading isn't available yet. Keep moving through warm-up; after a sampling warning, the last good number may remain on screen until fresh data arrives. If the mouse disconnects, reselect it and choose **START NEW TEST**. If the rate repeatedly dips during a steady motion, [record that movement](#quick-start) to see the individual intervals behind the dips.

### How it works

ClickSync counts movement reports in batches. It takes the change in that count over roughly **300 ms** and divides by the actual elapsed time: 300 motion reports in 0.300 seconds give 1000 Hz. The first motion starts a warm-up of at least 310 ms. The digits update about every 100 ms; the empty-packet percentage needs a full one-second window with at least one report.

Peak tracking begins 600 ms into each test segment. A higher rate must persist across motion observations for at least 20 ms; the lowest candidate in that stretch becomes the new peak. Rates near standard tiers are shown at that tier; other rates are rounded to whole Hz. A single high point in the scrolling graph need not raise the peak.

<a id="sensitivity-match"></a>

## Sensitivity Match: make a second mouse feel like the first

Your usual mouse is the **Reference mouse**. The mouse whose DPI you want to change is the **Target mouse**. The aim is for the two to report the same displacement when they travel the same distance on the pad.

1. Click **Bind** for the reference and move only that mouse. Bind the target the same way. Enter the **target's current DPI** (50–50000), then choose **NEXT**. *DPI here means movement counts per inch: at 800 DPI, moving one inch (2.54 cm) straight along an axis gives about 800 counts.*
2. Click **Start · S** or press `S` on the measurement page. Wait through the half-second preparation. Hold the mice side by side and move them together about **10 cm to the right** at a moderate speed, without twisting the pair or letting one slip ahead. Measurement ends automatically.
3. Read the recommended DPI, multiplier and percentage. A multiplier of **1.20** means increase the target's current setting by **20%**: at 800 DPI the recommendation is **960 DPI**. Use **Copy DPI** and enter it in the target's driver yourself.

To check repeatability before changing the driver, choose **Measure again**; that button starts another attempt immediately. To verify a setting you've already applied, update the target's current DPI in setup first. If there's too little data, slow down. If the reported paths don't match, check your grip. Losing focus cancels the attempt; after disconnection, rebind the affected mouse and re-enter its current DPI if it was the target.

### How it works

The target's current DPI converts movement counts into progress toward 10 cm. ClickSync aligns the two paths in time, compares their X/Y movements over matching intervals, and looks for a consistent ratio between the reference and target. It allows a fixed angle between the mice; rotating the pair during the swipe can make the sensors travel different distances. The recommendation is **current target DPI × fitted ratio**, rounded to the nearest integer.

<a id="performance-workspace"></a>

## Mouse Performance: examine a recording report by report

Mouse Performance records each report's movement and the time ClickSync started handling it. One swipe shows the path of the mouse, the size of each step, where updates arrived farther apart than usual, and the speed estimated from those measurements. You can [record one or two mice](#quick-start) or [open a saved recording from setup](#recordings). With a recording open, start with [reading time and position](#chart-workflows) or the [three worked examples](#chart-examples).

<a id="chart-metrics"></a>

### Choose a metric

Open **View detailed charts** to choose a plot. Each report gives signed horizontal (ΔX) and vertical (ΔY) displacement in *counts*. Adding those values along each axis gives the trajectory coordinates X and Y. A dual-axis plot shows both components for the same mouse. A, B and C identify different datasets. For a histogram, open [Distribution](#chart-distribution).

| What do you want to know? | Plot names in the menu | How to use them |
| --- | --- | --- |
| Where did the mouse go? | **Trajectory**; **X cumulative**, **Y cumulative**, **XY cumulative**; **Path length** | Trajectory draws the path with equal scales on both axes. Cumulative plots show each coordinate over time. Path length adds every step, including the return trip. |
| How much movement did each report carry? | **Displacement ΔX**, **Displacement ΔY**, **Displacement ΔX/ΔY**, **Step length**, **ΔX trend**, **ΔY trend** | On a horizontal swipe, inspect ΔY to see upward or downward drift. Step length gives the distance moved in one report. Each axis trend averages that component across nearby reports. |
| Did reports arrive evenly? | **Report interval**, **Raw polling rate**, **Interval trend**, **Polling rate** | Start with Report interval in ms to find individual long waits. Raw polling rate shows one point per valid interval in Hz, with Lines off by default. The two trends show changes that last across several reports. |
| How fast was the movement? | **X velocity**, **Y velocity**, **XY velocity**; **Velocity magnitude**, **Path speed** | Axis velocities keep direction; velocity magnitude combines them. Path speed uses all the distance traveled, so it can stay high at a turn even when outward and return displacement partly cancel. All read in m/s using the entered DPI. |

<a id="quick-start"></a>

### Record one movement

1. Choose **Single mouse** or **Compare two mice**. ClickSync remembers the mode, but you select the currently connected mouse or pair and enter their **DPI currently set in the driver** for each session. ClickSync uses the number you enter; it doesn't read it from the driver. If a device is missing, move it and click **Scan devices**.
2. Choose **Trajectory overview** and click **OPEN CHARTS →**. When you're ready to record, click an empty plot or press `S` in the chart window. The cursor locks so you can move without running into a screen edge.
3. Make a few steady swipes. Press `S`, press `Esc`, or right-click to pause and release the cursor. Click the **Displacement ΔX** or **Report interval** plot title to inspect the recording. If **View latest** appears, click it to bring the analysis up to date.
4. To add another swipe, choose **Resume · S**. It appends a segment to this recording and clears the analysis range. **End** finishes the recording and leaves it available to inspect or export; pressing `S` after that starts a new recording. **Reset** clears both the current recording and imported datasets.

Keep the chart window active while recording; switching focus pauses capture. Closing the chart window returns to setup and keeps the performance session. Export anything you want to keep before replacing the recording, changing tools, or quitting ClickSync.

<a id="chart-interaction"></a>

### Chart controls and reference

**Choose a layout.** **Trajectory overview** shows the path alongside up to three plots, initially **Report interval**, **Displacement ΔX**, and **Displacement ΔY**. During capture, `1`, `2`, and `3` toggle those monitors. After pausing, choose others under **Live charts**. ClickSync remembers your layout and monitor choices the next time you open the app. **Stacked** starts with **Displacement ΔX/ΔY** above **Report interval**, with aligned time axes. You can change either plot or drag the divider to resize it. **Single** opens one detail plot, initially **Displacement ΔX/ΔY**. Pause to change layouts or plot selections. All three layouts work with one or two mice and use the same recorded data.

<a id="chart-range"></a>

#### Inspect a stretch of a recording

1. **Open detail.** After pausing in Stacked or Trajectory overview, click a plot title to open its detail view. Hover a point to identify its report in the linked charts.
2. **Choose the time basis.** **Capture time** (the default) preserves the actual time between segments; it doesn't calculate an interval across a pause. **Session time** joins segments so you can review several swipes in succession and can change time-based results. If switching bases can't preserve the same reports in your analysis range, reset the range first.
3. **Set the analysis range.** In **From / To**, enter the start and end times in ms and press `Enter`. Both endpoints are included. **Reset range** restores the full recording.
4. **Fit the view.** **Global view** shows the full analysis range, including peaks. Where available, **Focus view** fits the main body of samples in up to one second around the middle of the analysis or manually positioned view. Once paused, drag to pan, scroll to zoom the time axis, or use `Ctrl` + scroll for the vertical axis. Trajectories zoom equally on X and Y. Zoom leaves the analysis range intact.

**Polling rate** opens in Global view by default, so you can see the full curve, including peaks. To inspect a shorter stretch, choose **Focus view**. ClickSync remembers that choice for the plot in that pane. In detail and Single layouts, interval and displacement trends, cumulative position, path length, and velocity or speed plots also start in Global view. A manual view of the same data or a saved preset for that pane takes priority.

During recording, the default Polling rate view expands as reports arrive. Live plots that follow time, such as **Report interval**, show the latest **800 ms** by default.

<a id="chart-layers"></a>

Under **Layers & view**, **Lines** joins samples, **Stems** highlights individual amplitudes, and **Trend** overlays smoothing on axis displacement or report interval plots. Lines and Trend are alternatives; neither adds reports. ClickSync remembers these layer choices and the histogram scale for each plot, as well as **Global** or **Focus** for time plots that offer both views.

The two long-gap switches start off each time you open ClickSync. With multiple mice, **Gap dataset** selects which mouse to check for [long steps](#chart-trajectory) or [long report intervals](#chart-gaps).

#### Follow one report across three plots

Pause and move the pointer inside the trajectory or a time plot. A white point selects the nearest report. Its details appear after a short hover, and the other plots highlight the same report. Click the plot to lock the card in place. Click any plot or the body of the card to dismiss it and its highlight. You can also press `Esc`. Move the pointer a little to resume hovering, or click again to lock a report immediately.

In Trajectory overview, when you hover over a point or lock it, each time plot on the right keeps the selected mouse’s reading in view. For example, if `ΔX −33 counts` falls below the horizontal displacement plot, the vertical scale extends downward immediately so you can see both the white point and the original range. The time axis pans only if the report falls outside the window.

Move to a point within the original range and the vertical scale usually returns after about 0.18 seconds, even if you hold the pointer still. If the next step is `ΔX −12 counts` and still falls outside that range, the scale draws back just enough to keep it visible. Briefly crossing an ordinary point on the way back to the large step leaves the scale steady. Ending the hover or unlocking the report restores the original scale immediately.

The trajectory card stays beside the white point and leaves room for the step leading into it. When it opens, it favors the side with fewer reports. As you move along the path, the readings stay on the same side even if the card covers a few extra reports. When a monitor plot is too small, the card can sit beside it.

To pan while reading, drag the plot with the card open. The card follows the same data point through the drag and stays visible when you release. A hover card resumes following your next movement. A locked card keeps showing the same report.

On the 2D trajectory, the highlighted line runs from the previous report on that device to the selected one. The first row of the card gives **Step length**, and the second shows its horizontal and vertical components under **Displacement**. A step of `ΔX 4, ΔY 1` has a length of **4.12 counts**. Below are the raw capture time, report interval, cumulative position and segment. The first report in a segment appears as a single dot with `—` for its interval. On a histogram, click a bar to pin its card. It shows the range, sample count, share and cumulative share through that bin for the selected device.

To compare two unmarked reports, lock the first and select **+ Mark**. Click the plot to unlock, then lock and mark the second report. New marks appear on the plot immediately. On the trajectory, a teal line connects each marked point to the previous report from the same device in the same segment. The endpoint takes the device’s color. A segment’s first report or a stationary step appears as a numbered point.

In detail view, mark cards sit beside the device legend in the title row, above the time range controls. The first line of each card shows the device, report number, ΔX and ΔY. The second shows the report interval and step length. A narrower window fits fewer cards per page. Use the arrows to browse the rest.

Click a card to hide its step, then click again to show it. Several steps can stay visible as you page. Open **Mark list** to show, hide or remove individual marks, or use the header switch to show all marks. **Remove all** clears the marks, not the recording. Select **Locate** to show a mark on the plot and lock its report details.

You can also choose **Delete mark** on a locked report card. The card closes and the number disappears from the plot, toolbar, and mark list. The original report is still available.

![Orange rings mark the same report on the trajectory, displacement and interval plots during an out-and-back swipe.](../UI/guide-motion.png)

Start with the orange rings at **7 ms**. The report adds **(+8, +6) counts** to reach **(28, 21)**. Positive ΔY appears above zero on the displacement plot and moves the point down on the trajectory. The previous report was at **5 ms**: compared with the preceding (+4, +3) steps, both movement and time doubled, so the illustrated average speed stayed the same. The interval plot shows the full **2 ms** wait even though, with a median of 1 ms, it doesn't meet the [threshold for a gold gap mark](#chart-gaps). At 10 ms the mouse reaches **(40, 30)**; at 20 ms it's back at **(0, 0)** after traveling **100 counts**.

<a id="chart-statistics"></a>

#### Match the sidebar statistic to the question

The summary beside the trajectory covers the **whole recording**: report count, travel in cm, and speed. During capture the speed describes roughly the last 30 ms; after pausing or ending, it is total travel divided by session time. For the same physical swipe, a 1600 DPI mouse can draw a path twice as wide in counts as an 800 DPI mouse. With each DPI entered correctly, the distances in cm should be similar. Changing the entered DPI affects the conversion, not the recorded counts or times.

In detail, the sidebar uses valid samples in **From / To**. For **Report interval**, **Mean** gives the average and **Std. deviation** the spread. About 99% of valid intervals are at or below **P99**; **Maximum** is the longest wait. A 1000 Hz recording can average 1 ms and still contain repeated longer waits.

<details>
<summary>Which statistics apply to the other plots?</summary>

For axis displacement and axis velocity, the mean absolute value and absolute peak describe movement size without left and right canceling out. Step length, velocity magnitude and path speed use the mean, P95 and maximum. On **Polling rate** and **Raw polling rate**, compare P5 (the low end) with the mean to spot dips. Both plots also give standard deviation. On trajectory and cumulative plots, the span of the X or Y coordinates is different from the distance traveled.

The report card shows each step length to two decimal places. Distribution summaries keep fractional counts for quantities such as mean displacement and step length. When no sample qualifies, the statistic displays `—`. Trends and velocities still use surrounding movement as context when you narrow the range.

</details>

<a id="chart-distribution"></a>

#### Read a distribution

Open **View detailed charts → Distribution** and choose the quantity to inspect. On **Report interval**, read the width of the main peak first. If a few long waits would squeeze the peak into a small part of the chart, a final bin marked `≥` collects them. Its card gives their share, while **Observed range** gives the longest individual wait. **P50 bin** and **P99 bin** are the first bins where the cumulative share reaches 50% and 99% respectively.

On **Displacement ΔX** and **Displacement ΔY**, zero separates the two directions. The sidebar gives the shares of negative, zero and positive reports on that axis. **Step length** measures movement size and can include fractional counts.

For recordings of different lengths, choose **Share %** to compare the proportion of each device's samples in each bin. **Samples** gives the counts. Devices share the same bin edges. Choose **A**, **B** or **C** in the statistics heading to read that device’s values. This also selects the dataset for export. To compare two time ranges on the same grid, turn on **Lock bins** before changing the range. Toggling the lock preserves your pan and zoom. Values beyond the outer bin edges are included in the corresponding end bin.

<a id="recordings"></a>
<a id="faq"></a>

### Save a recording or open it alongside another

To open a saved recording, choose **Import data** on the Mouse Performance setup screen and select a ClickSync JSON file. The charts open when it loads. You don’t need a mouse connected or selected.

If you're already in the charts, pause any active recording and open **Import & export**:

- **Export full data JSON…** saves **all raw reports for one dataset**, its DPI, capture segments and recorded integrity information. Choose the group under **Dataset for statistics & export**. Neither zoom nor **From / To** crops the file. Export A and B separately if you need both.
- **Import data JSON…** loads a recording as the primary dataset and clears earlier comparisons. Use any layout's home screen, including Single; from temporary detail, choose **← Overview** first.
- **Import comparison JSON…** adds a saved recording alongside the current analysis, including from detail. Up to **three datasets** can be shown: one live mouse or an imported primary plus two comparisons, or two live mice plus one comparison. A duplicate is refused; if full, you can replace the oldest imported comparison.

Live A and B share a capture start. Separate recordings keep their own times and DPI; opening two files doesn't line up the starts of two hand movements. **Dataset for statistics & export** selects which dataset the sidebar describes. Hovering over B or hiding A doesn't select B for statistics. For a repeatable comparison, see [How can I compare two mice or two setups?](#compare-tests).

The file picker accepts ClickSync JSON versions **4–8**, up to **4 GiB per file**, subject to available session memory and report limits. Export writes version **8**. Older files may have unknown integrity. If you see **Recording interrupted** or **Incomplete data**, keep the file for diagnosis if useful. Reconnecting can't restore that part of the recording: reselect the device and start a fresh test before making a comparison.

### How it works

ClickSync takes a Windows high-resolution timestamp before its capture thread decodes each Raw Input message. A recording therefore pairs the movement carried in a report with the time ClickSync started handling it. It doesn't measure how long it took for a hand movement to appear on screen.

<details>
<summary>How are interval, polling rate, trend and speed calculated?</summary>

- **Report interval** subtracts consecutive timestamps. The first report and non-positive differences yield no interval. **Raw polling rate** takes `1000 / interval_ms` for each valid interval. For 0.5 and 1.5 ms, the values are 2000 and about 667 Hz. Their arithmetic mean is about 1333 Hz. The two intervals together span 2 ms, corresponding to 1000 Hz overall.
- **ΔX trend** and **ΔY trend** average the signed displacement along each axis in a centered 12 ms window. The two timing trends use a centered 75 ms window. **Interval trend** averages intervals after trimming roughly 10% from each end of the sorted values. **Polling rate** divides the number of valid intervals by their total duration in seconds. Both timing trends then use exponential smoothing with a 60 ms time constant. Sparse windows expand toward nearby samples, targeting three for displacement and seven for timing. These settings are fixed.
- **Velocity** divides the change in accumulated position by the elapsed time in a short window, then converts counts to physical distance using the entered DPI. It limits isolated spikes and smooths the estimates forward and backward in time. **Path speed** uses the sum of the lengths of the steps instead of the change in position.

</details>

To investigate a gap in a movement trace in a live or imported recording, start with two neighboring dots. Read the time between reports first, then the movement the later report carried.

<a id="chart-workflows"></a>

### Time: when did the next report arrive?

Pick one mouse and one uninterrupted segment, using **Capture time** (the default). On **Displacement ΔX**, each dot sits at the time ClickSync's capture thread started handling that report; its height is the horizontal movement the report carried. To read a blank stretch, hover the dots on either side. If their report numbers are consecutive, ClickSync recorded no separate report from that mouse between them. A dot *at zero* is different: a report arrived, with no X movement.

**Report interval** uses the same horizontal time axis, so the blank occupies the same stretch of time. What changes is the vertical axis: the height of the **later dot** tells you how long the wait was, in milliseconds. A steady 4000 Hz stream gives intervals near **0.25 ms**; at 1000 Hz the reference is **1 ms**, at 8000 Hz **0.125 ms**. A taller dot at the right edge of a blank is a longer wait for ClickSync, not a count of missed hardware packets.

<a id="chart-gaps"></a>

In a paused time-series detail plot, turn on **Mark long time gaps** under **Layers & view** to show long waits as gold bands. Click **?** to the left of the switch to see the rule without changing the layer. An interval is flagged only if it is longer than **both three times the median interval and 0.5 ms**. The median uses valid intervals whose later report falls within the **From / To** analysis range.

![Horizontal displacement over time. Gold bands mark long intervals. The window readout shows eight gaps averaging 1.16 ms.](../UI/guide-time-gaps.png)

In this recording, typical intervals were about **0.25 ms**. The eight gold bands in the original window averaged **1.16 ms**. **Time gaps in view** updates as you pan. Each visible band contributes its full duration, even when only part is on screen. To read a single wait, hover its later dot on **Report interval**.

<a id="chart-trajectory"></a>

### Space: how far apart are two reported positions?

On **Trajectory**, neither axis is time. The coordinates are accumulated X and Y movement in **counts**, not screen pixels. Positive X goes right and positive Y goes down. Look up two consecutive report numbers: subtract the first position from the second and you get the later report's signed X/Y movement. A wide step means more movement in that report. The space between the dots doesn't tell you how long it took or whether a packet was lost. Where a path crosses or retraces itself, use the report numbers rather than assuming the nearest dot came next.

After pausing or stopping capture, turn on **Mark long trajectory gaps** in Trajectory overview or under **Layers & view** in trajectory detail. Each unusually long step automatically marks its ending report. On the trajectory, a teal line shows the step. On **Displacement ΔX** and **Report interval**, the same number identifies that report’s movement and timing. Use **Gap dataset** to choose the mouse, or click **?** to the left of the switch to see the step-length rule.

Click the numbered step on the trajectory to read its length and ΔX/ΔY. To read the time between the two reports, open **Report interval** and click the same number, or choose **Locate** in **Mark list**. Click the plot or press **Esc** to dismiss the locked card. Clicking the mark’s toolbar card hides or shows it across plots.

Switching plots or layouts keeps the marks in **Mark list**. Turning **Mark long trajectory gaps** off hides marks made only by that switch and leaves manual marks in place. Turning it back on restores the same numbers and visibility settings. To remove a mark, select **Delete mark** on its locked card; it won’t reappear when you turn the switch back on.

ClickSync treats recurring short and long steps as part of the local movement pattern. For example, if nearby steps regularly alternate between 3 and 7 counts, the reference is 7 counts. A step of 23 counts or more gets a mark even when its interval is typical.

The reference uses up to 32 neighboring steps on either side in the same capture segment. A side with at least three steps contributes the 90th percentile of its nonzero step lengths, or zero if all its reports were stationary. Use the higher value if both sides qualify. If neither side qualifies, the step is not marked automatically. The threshold is three times the reference plus 2 counts: with a reference of 2 counts, a step of 8 counts gets a mark.

<a id="chart-examples"></a>

### Three patterns in real recordings

#### 1. Why did the long wait end with a small step?

Follow three consecutive reports recorded while drawing circles by hand with the F1 V3 in wireless mode. In each screenshot, the two white squares mark one report. The left plot gives its position and the right plot gives its horizontal displacement at the recorded time. The original screenshots call the latter **X counts**. In the chart menu, choose **Displacement ΔX**. The position readouts give the counts exactly. The intervals below are estimates from the time axis.

**#3852: the last report before the wait.** The trajectory reads **(1159, −791)**. On the time plot, the neighboring reports carry about 9–10 counts to the right. Use #3852 as the reference for the next step.

![Report 3852 selected at the start of the long time interval.](../UI/guide-atk-3852.png)

**#3853: the wait ends, but the step is small.** About **3.27 ms** later, the position is **(1169, −792)**. Subtract #3852: the report carried only **(+10, −1)**. The wide blank on the time axis is *behind* this point; the wide step on the trajectory is still *ahead*.

![Report 3853 selected after the long wait; its X movement is ten counts.](../UI/guide-atk-3853.png)

**#3854: the large step arrives almost immediately.** About **0.24 ms** later, the position is **(1289, −804)**. That's **(+120, −12)** relative to #3853. The two reports are close in time at the application but far apart on the trajectory.

![Report 3854 selected at the far end of the spatial step, with ΔX at +120 counts.](../UI/guide-atk-3854.png)

The older, small report (#3853) arrived first. The mouse had continued accumulating movement while that report waited, and #3854 carried the accumulated **(+120, −12)**. **About 0.24 ms separates the times ClickSync began handling the two reports; it isn't the time the hand took to move 120 counts.**

What held up transmission is a separate question. Interference or a temporarily busy wireless link could have delayed it. The firmware could also have run its transmit task late or encountered a fault. The application timestamps don't distinguish those causes.

Across both reports the mouse delivered **(+130, −13) counts in about 3.51 ms**. At 4000 Hz, that works out to **130 ÷ 3.51 × 0.25 ≈ 9.3 counts of rightward movement per nominal interval**, close to the neighboring 9–10. What the application missed were separate updates along the way, not that net movement. A step twelve times larger doesn't tell you twelve packets were lost. In a different recording, a Windows scheduling delay could also put a long wait before closely spaced reports, while leaving each one's movement unchanged. Movement discarded and never included later would instead leave a one-way swipe short.

#### 2. Why can a smooth circle produce two bands of horizontal displacement?

![Horizontal displacement during two separate circular-motion tests. The LAMZU trace on the left splits into two bands near its crests. The trace on the right follows a narrower band.](../UI/guide-count-bands.png)

At the crest on the left, some purple reports carry about **30 counts** of rightward movement and others **37–38**. The gray trend runs between them. Why are the bands far apart at a crest but close together near zero? During a circle, **ΔX measures the horizontal part** of the movement. It is large when the mouse is traveling mostly sideways and small when the direction turns nearly vertical. The right-hand recording has a narrower band. Both plots are labeled 2300 DPI, but they are separate movements.

One explanation starts with [three events inside the reporting cycle](https://xbabtech.com/blog/firmware/): the sensor captures frames, the mouse controller reads the accumulated movement over its SPI link, and the PC polls the mouse or receiver over USB. If sensor frames finish at slightly different times relative to the reads, one report can cover one more frame than another. When horizontal speed is high, that extra frame contains appreciable X movement. Near the zero crossing it adds little, so the bands draw together.

In [a separate experiment by firmware developer qsxcv](https://xbabtech.com/blog/sensorlock/), the sensor ran at about **19,800 frames/s** with **4,000 USB reports/s**. One reporting interval was `1 / 4000 s = 250 µs`; on average it contained `19,800 / 4,000 = 4.95` frames. At those rates, 20 intervals span 5 ms and contain 99 frames: **19 reports with five frames and one with four**. At steady speed the four-frame report carries `4 / 5 = 80%` as much movement. The author observed that roughly 20% dip every 5 ms.

To put those numbers on the scale of the left plot, *suppose* the mouse moved about 7.5 horizontal counts per sensor frame near a crest. Four frames would give **30 counts**; five would give **37.5**, about 37 or 38 in integer reports. This illustrates the band spacing without requiring a change in hand speed. The 19,800 and 4,000 rates belong to the author's experiment; the LAMZU screenshot does not reveal its sensor frame rate.

**Motion Sync** and **Frame Sync** address different parts of this problem. In the Motion Sync design the author describes, the sensor buffers measured movement and apportions it to regular read intervals according to their duration. That can narrow the band, but holding movement for a later read can also make the reported data older. [Frame Sync](https://www.razer.com/technology/razer-focus-pro-sensor) instead adjusts **when the sensor captures its frames**. An integer number of frames per reporting cycle and a stable alignment between captures, reads and USB polls let each report cover the same number of frames. Two nominal rates that divide evenly do not, by themselves, keep independent clocks aligned.

The narrower band therefore tells you the step sizes were more consistent *in that recording*, not which sync mode was active or how quickly the motion reached the screen. For a comparison you can make in ClickSync, repeat the circles with one mouse and change only its Motion Sync setting. Compare the band spacing and **Report interval** across equally long runs.

#### 3. Why do reports alternate between neighboring integers?

![A different recording zoomed in on the horizontal displacement of individual reports. Lines connect reports at 6, 7 and 8 counts.](../UI/guide-count-steps.png)

A line falling from **7 to 6** is not a reversal: both reports describe motion **to the right**, with the second moving one count less. Turn **Lines** off and the steep diagonals disappear. The dots remain on two distinct rows, 6 and 7 on the left, 7 and 8 on the right. A mouse can output this kind of pattern even while moving steadily.

An optical mouse lights a small patch of the pad and compares its texture across successive images to estimate X and Y movement. The **counts per inch** setting (CPI, labeled DPI in ClickSync) sets the scale of the output. At 2300 CPI, one count along an axis nominally represents `25.4 mm / 2300 ≈ 11.04 µm` of travel. It is neither one pixel in the sensor's image nor one screen pixel. The controller collects the movement and sends signed whole-number changes in its reports. [Avago's ADNS-3080 data sheet](https://s3.amazonaws.com/snapeda/datasheet/ADNS-3080_Avago.pdf) illustrates the optical and controller stages on pages 1 and 25; [Windows Raw Input](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawmouse) delivers the resulting integer X/Y changes to ClickSync.

Suppose a steady rightward speed corresponds to **7.25 counts per report interval**. A simple way to report whole counts is to track the running displacement from zero, emit only the whole counts reached, and keep the fraction for the next interval:

| End of interval | 1 | 2 | 3 | 4 |
| --- | ---: | ---: | ---: | ---: |
| Accumulated displacement (counts) | 7.25 | 14.50 | 21.75 | 29.00 |
| Whole counts reached | 7 | 14 | 21 | 29 |
| Change since the last report | **+7** | **+7** | **+7** | **+8** |

After four intervals the reported steps sum to **29 counts**: the fractions changed *when* the extra count appeared, not the final distance. Keeping unreported movement for the next reading is one [documented optical-device design](https://patents.google.com/patent/US20050001817A1/en) (Figure 3; claims 2–3). The table illustrates that principle, rather than reconstructing the rounding rule of the mouse in the screenshot.

At the same speed and CPI, a higher report rate leaves less movement per report. A one-count step then stands out more: it is much larger relative to 7 counts than to 37. That is the useful distinction between the last two examples: adjacent integer rows are consistent with the resolution of the output itself; bands separated by several counts, widening with horizontal speed, are a reason to investigate how movement is divided among reports.

<a id="angle-calibration"></a>

## Angle Calibration: straighten a natural swipe

If your comfortable left-to-right swipe consistently climbs or dips, this tool estimates a rotation to bring that movement closer to horizontal. In the driver, first set rotation to zero, turn off angle snapping and keep DPI fixed.

1. Click the measurement area to lock the cursor. Move the mouse you want to calibrate; the first eligible movement selects it.
2. With your normal grip, sweep left and right repeatedly. Follow **Swipes / 30** and the **Accepted** and **Rejected** counts. Give each stroke enough horizontal travel; at low DPI that can mean a wider sweep.
3. Read **Mean correction** in degrees alongside **L/R difference** and **Stroke SD**. If the leftward and rightward estimates agree and strokes repeat well, try the correction. A large L/R difference means one angle will be a compromise. A large Stroke SD means even strokes in the *same* direction varied; repeat the test with your normal grip before settling on a number.

`Esc` or right-click pauses and keeps accepted strokes; the unfinished stroke is discarded. Click again to continue with the same mouse. **Copy angle** copies one decimal place without a unit. Apply it manually using your driver's sign convention, then click **Reset** and measure the remaining tilt. Switching mice starts a fresh count.

### How it works

Direction changes separate the motion into strokes. ClickSync samples each usable stroke at equal distances along its path and estimates its overall direction, so a slow part with many reports doesn't outweigh the rest. Very short, fast or poorly defined strokes may be rejected. ClickSync finds a representative angle for leftward strokes and another for rightward strokes, then gives each side equal weight. It needs **30 alternations of accepted strokes** and enough usable strokes on both sides. Stroke SD describes the spread of your strokes, not an error bound for the recommended angle.

<a id="key-detection"></a>

## Key Detection: check buttons, wheels and keys

Leave **Key Detection** in front and operate one device at a time. The page is ready as soon as you open it. It counts by button or key, without asking you to choose a mouse or start a recording. Switching to another tool clears this page's statistics.

- **Mouse buttons:** test the left, right, middle and two side buttons. For an unexpected double click, try a series of deliberate single clicks spaced well apart. Look for one physical click that adds two reported presses, and check their **Press interval** (down to next down). **Hold duration** measures a different interval: down to up. You can also see the current state and the press/release counts.
- **Wheel:** scroll upward slowly and watch the two direction counters, then repeat downward. If the opposite counter sometimes increments, try the same motion several times to see whether it repeats.
- **Custom key:** click **Choose key**, then press the key to test. That first press selects it; following presses and releases count toward its statistics. `Esc` cancels selection. **Reset statistics** clears counters but keeps the key; **Clear key** removes the selection as well.

### How it works

Mouse and custom-key double-click thresholds are independent and default to **80 ms**. Two consecutive presses with a positive interval **strictly shorter** than the threshold add one double click. A pair of intentional presses 60 ms apart qualifies at 80 ms but not at 50 ms. This count reflects the threshold you chose, rather than the Windows double-click setting or a verdict on the switch. Enter a value above 1 and below 1000 ms; invalid input restores 80 ms.

The latest positive press interval and hold duration are shown even for a long wait or hold. For the **minimum and average**, only press intervals strictly between **0.2 and 3000 ms** and hold durations strictly between **0.2 and 5000 ms** count. A held key's repeat messages do not add new presses. Each vertical wheel report increments its direction once, regardless of how far it scrolls a page.
