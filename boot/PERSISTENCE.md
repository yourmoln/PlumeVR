# ALVR 20.14.1 会话持久化

在未纳入 Git 的临时上游副本上，先执行 `control/overlay.py` 的 `apply(root)`。随后调用一次下列函数。它与 `boot/apply.py` 的重启处理可以按任意先后顺序应用。

```python
from boot import persistence

persistence.apply(root)
```

补丁修改副本内的 `server_io/src/lib.rs`、`server_io/Cargo.toml` 与 `server_core/src/web_server.rs`，在 `server_io/src` 生成 `plume_persistence.rs`。它为已有的 serde_json 启用 `float_roundtrip`，防止读写时无关小数发生末位变化。没有增加依赖包。

## 提交与错误处理

调用方继续在 `SESSION_MANAGER` 写锁内操作。请求先修改独立草稿，生成并验证派生设置，将变更合入上次加载的原始 JSON。保留未更改的字段，包括未知扩展、未激活的选项和其他设备记录。显式删除整个设备或替换数组时，被删除的内容随之移除。格式与对象键顺序可能变化。

临时文件与目标文件在同一目录，以独占新建方式打开，写完后调用 `sync_all`，复核原文件内容，再用 `fs::rename` 替换。成功后才发布新会话、派生设置与事件。替换失败保留原文件并清理临时文件。此机制依赖驱动是运行期间的唯一写入者。最后一次内容核对与重命名之间无法排除任意外部程序的竞争，也不保证断电后目录元数据已经持久化。

| `/api/dashboard-request` 返回值 | 含义 |
| --- | --- |
| 200 | `Trust`、`RemoveEntry`、`SetValues` 或 `UpdateSession` 已提交，或请求值已一致 |
| 400 | 未知设备、无效路径、错误类型等无效请求 |
| 409 | 磁盘内容与加载时不符。停止编辑并重新加载会话 |
| 500 | 读取、写入、同步或替换失败。检查文件占用、权限和可用空间 |

当用户移除正在串流的设备时，先持久化删除，再由上游的在线检查发现设备已消失并停止串流。该设备的旧线程报告 `Disconnected` 前暂缓同名发现。失败时不排队删除，不改信任状态。设备仍在广播时，后续可以再次作为未配对设备被发现。

有效 UTF-8 BOM 在读取时剥离，并在首次保存时去除，供原生读取器使用。单纯打开正常文件、重复信任、重复设置和手动 IP 顺序变化不重写文件。启动清理合并为一次提交。已有文件损坏、不可读或不符合固定版本结构时，保留原文件，当前实例拒绝写入。恢复文件后须重新载入。

上游的 `session_mut()` 在作用域结束时尝试提交，失败时记录错误并丢弃草稿。需要根据保存结果做后续操作时，显式调用 `commit()`。例如，在已经导入 `AnyhowToCon` 的握手函数里，可在发送重启通知前使用以下代码。

```rust
let mut draft = session_manager_lock.session_mut();
draft.openvr_config = new_openvr_config;
draft.commit().to_con()?;
```

内部连接线程必须能在存储不可用时退出。只有内部连接状态及启动清理中的临时状态可在写入失败时先在内存中更新，下次成功保存会从上一次落盘基线补齐。这不适用于控制请求、信任、移除、设置或 OpenVR 配置。未指定会话路径的上游内存模式仍然可用。

## 隔离回归

在 Windows x64 的 MSVC 开发环境中，从 PlumeVR 仓库运行。需要 Python 3.11+、Rust、已缓存的上游依赖和固定上游的 OpenVR 头文件。

```powershell
python -B boot/verify_persistence.py --source ../ALVR --work-dir ../first-run-review
```

脚本仅将相关 crate 和头文件复制到指定工作目录的临时子目录。它离线构建，检查裁剪后的依赖都来自固定锁文件，在进程内调用真实 HTTP 处理函数。测试不绑定端口，不启动连接线程，不接触 OpenVR 注册或设备。临时树在退出时清理，保留工作目录中的 Cargo 构建缓存。

测试用 Windows 文件共享模式阻止目标替换，核对 HTTP 返回值、内存快照、磁盘字节、派生设置和待移除队列。另覆盖 BOM、嵌套扩展、重复提交、错误批次、重试、重载、过期写入、临时文件创建失败和并发读取。
