# D3D11 / NVENC 平衡档离屏对照

本实验比较 PlumeVR 在 Windows 上的复制输入和直接注册输入。默认仅编译和链接。离线单测与编译成功只能证明测试程序可构建、检查逻辑符合预期。平衡档的显存差值和码流一致性需要另行实测。

## 离线使用

从 PlumeVR PC 仓库根目录运行，所有命令行路径相对于当前目录。需要 Python 3.11+、Git、x64 MSVC、Windows SDK 和本地 ALVR v20.14.1 检出，含已初始化的 openvr 子模块。

```powershell
python -B gpu/tests/scale/test_offline.py -v
python -B gpu/tests/scale/run.py --source ../ALVR --work-dir ../gpu-scale-build --sdk ../tools --through build
```

使用已有 Windows SDK 的 x64 Developer PowerShell 时可省去 `--sdk ../tools`。指定它时，目录下应有解包后的 `microsoft.windows.sdk.cpp` 和 `microsoft.windows.sdk.cpp.x64`。省略 `--through` 等价于 `--through build`。两种写法均不执行测试程序，不调用 nvidia-smi，不写结果。离线单测使用内存中的模拟数据，禁止启动子进程。

`--work-dir` 必须在 PC 仓库、ALVR、openvr 和指定的 SDK 目录之外。测试使用此目录下的独立临时树，退出后清理源码副本、编译物、临时驱动目录和原始码流。建议为本实验使用专用目录，避免多次验证并发写同一份报告。

构建复用 `gpu/tests/check.py`，核对 ALVR 提交 `a9f6542fa507a841f40ab4f3fcb531427cd02550` 和 openvr 提交 `4c85abcb7f7f1f02adaf3812018c99fc593bc341`，只从本地 Git 归档读取。仅向临时副本应用 `control/backports.py` 和 `gpu/apply.py`。使用实际的 FrameRender、FFR、VideoEncoderNVENC、NVENC 封装、IDR 调度和 NAL 解析代码。测试替代宿主日志与 FFI 回调，移除副本中提高优先级和改变显示帧延迟的调用。不连接真实驱动目录，不启动 SteamVR 或游戏，不访问头显或抓取桌面。

## 用户主动执行硬件验证

仅在电脑空闲、允许短时使用 GPU 且能接受下述采样局限时执行。必须同时指定 `--through verify` 和 `--save`。仅提供其中一个参数会直接退出。

```powershell
python -B gpu/tests/scale/run.py --source ../ALVR --work-dir ../gpu-scale-build --sdk ../tools --through verify --save
```

* 编译前和每个测试子进程前均检查 nvidia-smi。仅允许单块 NVIDIA GeForce RTX 3080，总显存至少 10000 MiB、空闲至少 4096 MiB，GPU 和显存控制器利用率各不超过 10%，编码器与解码器均为 0%，温度不高于 60 °C。读数缺失、多卡或条件不满足即中止，不自动重试。
* 一次一个无窗口子进程，相邻进程间隔 1.1 秒。最多 9 个进程、67 帧。每进程 3 或 8 帧，帧间调用 Sleep(16)。进程耗时达到 3 秒就不继续，超时 6 秒终止该进程。90 Hz 是编码器和时间戳配置，实际运行没有按 90 帧每秒压测。
* 进程核对 DXGI 适配器与 D3D11 设备的 LUID。阶段采样和独立采样线程读取节点 0 的 LOCAL CurrentUsage。达到 184 MiB、预算低于 512 MiB 或查询失败即退出。后台采样间隔受系统时钟与调度影响。
* 先导峰值按像素数比例放大后须低于 164 MiB。加入合成和眼纹理前，在编码器对照的最大采样值上预留 76 MiB。加入读回前，在四个合成进程的最大采样值上预留 16 MiB。两项合计值均须低于 176 MiB。实际创建双眼纹理前另检查进程峰值低于 128 MiB。
* **256 MiB 仅是资源控制目标，无法通过 DXGI 采样强制硬上限。** 预检只反映当时负载，采样可能错过瞬时峰值，驱动内部占用也未必计入本进程。离屏测试仍使用共享 GPU，无法保证桌面完全无感。如果必须保证绝对上限或零干扰，请只运行离线命令。

## 实验设计

| 阶段 | 独立进程次序 | 每进程帧数 | 输入与目的 |
| --- | --- | ---: | --- |
| pilot | 复制 | 3 | 1536×672，估计升档余量 |
| encoded | 复制、直传 | 8 | 直接上传 2176×960 合成图案，单独观察编码路径 |
| balanced | 复制、直传、直传、复制 | 8 | 两个 1856×1856 眼纹理，合成至 3712×1856，经 FFR 输出 2176×960，正反顺序各一对 |
| verify | 直传、复制 | 8 | 另起进程，在编码前读回每帧最终纹理，逐行去除填充后核对 SHA-256，排除在显存差值之外 |

方形单眼是实验假设，实际协商高度依头显而变。使用固定的整数图案和移动 UV，RGBA8 sRGB、SDR、HEVC P3、低延迟、单遍、空间 AQ、CBR、关闭色彩校正。第 0、2、5 帧分别请求 65、55、65 Mbps，第 0 和 4 帧请求 IDR。FFR 中心尺寸为 0.45、0.4，偏移为 0.4、0.1，边缘比例为 4、5。

两个临时中文驱动根目录以 `plume-direct-nvenc.flag` 区分路径。检查初始化模式和回退日志，任何回退均使对照无效。核对每帧的参数回调次数、视频输出次数、时间戳、IDR 标志、NAL 类型及配置头。比较捕获文件的完整字节，包含配置头、视频和帧元数据。两次读回的各帧像素摘要须相同，且每组 8 帧互不重复。两组读回码流还必须与四组无读回平衡档码流逐字节相同。读回会影响同步和内存，所以只用作验证。

## 结果解读

进入硬件验证后，程序用临时文件原子替换 `--work-dir/latest.json`，包括预检拒绝或中途失败时的未完成报告。以退出码为 0、对应本次的 `utc` 和 `complete: true` 为准。路径检查失败或进程被强制结束时可能仍保留旧文件。失败时检查 `stop` 和最后一个成功的阶段。

* `runs` 逐进程记录 PID、路径、尺寸、预检、输入摘要、捕获摘要和原始数据。`samples_by_stage` 的列顺序见 `samples_layout`，LOCAL 和 NON_LOCAL 均以字节计。`device` 是本进程创建设备后的基线，`before` 和 `after` 为 Transmit 前后，`peak_local` 含后台采样。
* 主读数 `median_local` 取第 2 至 7 帧的 `after` 中位数，`range_local` 为同一区间的最小和最大读数。先导仅取第 2 帧。`packets` 保存参考码流的逐帧长度和摘要。
* `comparisons` 中 `delta_local` 为复制组中位数减直传组中位数，`delta_above_device` 为各自先扣除设备基线再相减。除以 1048576 得 MiB。两次平衡档差值应分别报告。若符号反转，或组内波动、基线漂移与差值相当，应说明未能稳定区分。
* 2176 × 960 × 4 = 8,355,840 字节，即一张纹理的逻辑载荷 7.96875 MiB。分配粒度、驱动缓存和驻留状态均会影响 DXGI 计数。短时采样不能证明长期常驻节省、真实游戏性能或其他编码配置的画质。
