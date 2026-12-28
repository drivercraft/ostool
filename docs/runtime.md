# ostool 运行时架构与迁移指南

在已配置的项目里，仍然用 `ostool run qemu` 启动系统。变化在于谁负责运行它。CLI 负责编译、准备参数和显示终端。本机服务启动 QEMU、收集输出、判断测试结果，最后回收子进程。另开一个终端就能查看或取消任务，无需再打开串口。

## 重构前后有什么区别

| 场景 | 重构前 | 重构后 |
| --- | --- | --- |
| 本机运行 | 每个 CLI 进程分别管理 QEMU 或项目串口 | 同一用户的 CLI 连接本机服务。服务管理进程、串口和任务 |
| 实验室运行 | 远程板卡由独立的服务器代码管理，本机和远程的执行路径不同 | 本机和实验室复用板卡接口、调度器和启动逻辑，按部署方式选择策略 |
| 两块板共用一个电源通道 | 只看板卡是否空闲，无法完整表达共享设备冲突 | 同时检查板卡、串口、电源通道等资源。互不冲突的任务可并行 |
| 查看运行结果 | 本机结果主要由发起命令的终端显示 | CLI、SDK 和网页可按任务 ID 查询同一份状态和输出 |
| 程序异常退出 | 本机运行依赖各条命令自己的清理逻辑 | 服务负责清理。Local 重启后隔离未确认释放的硬件，不自动重放上电或启动操作 |

## 运行时如何分工

`ostool-core` 和 `ostool-service` 是 Rust 库。运行一次本机任务通常涉及三个进程，即发起命令的 CLI、可复用的本机服务和本次启动的 QEMU。实验室部署由 `ostool-server` 在连接设备的主机上运行服务。

```mermaid
flowchart TD
    cli["ostool CLI / cargo-osrun"] --> client["共享客户端"]
    sdk["TGOSKits / Agent"] --> client
    client --> local["本机进程 ostool service run"]
    client --> lab["实验室进程 ostool-server"]
    studio["本机 Studio"] --> local
    web["实验室管理界面"] --> lab
    subgraph shared["每个服务进程内部复用的代码"]
        api["ostool-service · REST / WebSocket / SSE"]
        sessions["会话、启动流程、控制连接"]
        core["ostool-core · 资源调度、任务记录、输出检查"]
        api --> sessions --> core
    end
    local --> api
    lab --> api
    core --> qemu["受管理的 QEMU 进程"]
    sessions --> uart["串口与启动协议"]
    core --> device["电源控制与启动文件"]
```

图中两条入口表示两种部署选择。每个服务实例都有自己的板卡清单、等待队列和任务历史。两个实例在同一台主机上时，通过操作系统文件锁协调可识别的共享资源。不同主机之间没有全局调度器。在本机创建的任务要到本机服务查询。

| 需要做什么 | 入口 | 谁来执行 |
| --- | --- | --- |
| 只编译项目、制作 FIT 镜像 | 项目构建命令 | CLI，可离线完成 |
| 运行宿主机 QEMU、扫描串口、登记本机板卡 | `ostool run qemu`、`device scan`、`board setup` | Local |
| 使用项目指定的临时串口、直接连接 axloader 设备 | `ostool run uboot`、`ostool axloader` | Local |
| 申请已登记的板卡、连接串口、查询任务 | `ostool board run`、`board connect`、`job` | 由目标服务地址选择 Local 或 Lab |

### 本机与实验室的策略

`ostool service` 启动的 Local 只服务于当前系统用户，使用独立的本机板卡清单。通过 HTTP(S) 访问的 `ostool-server` 都属于 Lab。它的 `local` 和 `public` 两个版本都从环境变量或 `.env` 读取部署配置，在未设置 `OSTOOL_DATABASE_URL` 时使用数据目录下的 `ostool.sqlite3`。可通过 `sqlite:///绝对路径/ostool.sqlite3` 指定文件，也可通过 PostgreSQL URL 使用已有的 PostgreSQL。数据库连接失败会中止启动。更改 URL 不会搬迁数据，已有部署应保留原连接设置。公网版的账号、双重验证和发信限额保存在同一数据库，短期 IP 计数在进程内维护。公网用户排队时，服务器在分配前重新核对可用的租用时段。

| 项目 | 本机服务（Local） | 实验室服务（Lab） |
| --- | --- | --- |
| 启动 | 首次使用本机硬件时自动启动，也可以手动运行 | 管理员部署并启动 `ostool-server` |
| 连接 | `local://service/` 指向回环地址的动态端口，使用当前用户的私有凭证 | 显式配置 HTTP(S) 地址，按环境使用受信网络或 OAuth 网关 |
| 普通板卡会话 | 心跳有效期 30 秒，可显式保留以便重连 | 默认心跳有效期 10 秒 |
| 电源 | 服务启动、普通会话释放时默认保持电源状态。项目明确配置的复位、关机命令仍会执行 | 对受管电源采用实验室上电、释放关机策略。手动供电仍由操作人员负责 |
| 可选功能 | 可安装 Studio。默认关闭常驻 TFTP、网络测试和虚拟实验室 | 可按配置启用集中 OTA、网络测试、虚拟板卡和管理界面 |

## 一次任务如何运行

以 `ostool board run --board desk-1 --wait-timeout 60s` 为例。项目已经配置好板型和启动参数，板卡也已在目标服务登记。

1. **选服务。** CLI 读取命令行、项目和全局配置，连接目标服务。远端连接失败会报错，不会改用桌上的板卡。
2. **申请资源。** 服务根据板卡配置算出本次需要的资源集合。能同时取得整组资源才会发放租约。等待期间不会占住其中一部分。指定 `--wait-timeout 0s` 可以在冲突时立即返回。
3. **建立会话。** 会话记录谁在使用哪块板，客户端通过心跳续期。同一时刻只有一个串口控制连接。其他人可以通过任务日志观察输出。
4. **执行启动。** 以 U-Boot 为例，服务与板卡交互并返回加载地址，CLI 制作 FIT，服务接收并校验镜像，再按配置通过 YMODEM 或 TFTP 传输。服务执行启动命令并根据输出判断检查结果。
5. **结束与释放。** 任务记录结果。普通会话结束后，服务关闭串口、按策略处理电源并清理临时文件。释放完成前，冲突的下一次申请不能使用这组资源。显式保留的会话可以在任务结束后继续占用板卡。

例如 A、B 共用继电器通道，C 有独立电源和串口。A 运行时，B 等待，C 可以立即运行。要让调度器识别共享通道，两块板的自定义电源配置必须使用相同的 `resource_id`。未填写标识的自定义电源会按同一通道处理。

Lab 启动恢复和 OTA 下发也通过同一个调度器申请板卡及关联资源，不会生成用户会话。启动时无法确认硬件清理成功，调度器会隔离相关资源并保留管理员设置的启用状态。OTA 遇到资源冲突会等待下次设备上报再尝试，已有会话中的试运行确认与启动操作互斥。

### 板卡、租约、会话、任务和连接

| 名称 | 回答的问题 | 示例 |
| --- | --- | --- |
| 板卡（Board） | 目标设备是哪一块 | `desk-1` 及其串口、电源和启动配置 |
| 租约（Lease） | 当前谁可以使用这组资源 | 会话持有板卡和共享电源通道，释放后下一次申请获得新的代次 |
| 会话（Session） | 谁在一段时间内使用板卡 | 保留会话后可断开再连接，最后一次心跳后一小时过期 |
| 任务（Job） | 某次操作的结果是什么 | 一次 QEMU 运行、U-Boot 启动或串口连接的状态与日志 |
| 控制连接（Attachment） | 客户端通过什么通道收发数据 | 连接服务的 WebSocket，负责终端输入、输出和控制消息 |

直接运行 QEMU 无需登记板卡或创建可重连的板卡会话。服务为这次运行申请进程和已识别的网络端口资源。控制连接断开会触发取消与清理。网页只读查看任务日志，不会占用控制连接。

## 安装与日常使用

在仓库根目录执行 `cargo install --locked --path ostool`。Linux 需要 libudev 开发包。使用 QEMU 时安装目标架构的系统模拟器，转换 ELF 时需要 Rust 的 `llvm-tools` 组件。默认 CLI 构建不调用 pnpm，也不依赖 systemd。

在已配置的 QEMU 项目里运行以下命令。第二个终端中的 `JOB_ID` 替换为任务列表返回的 `id`。

```sh
# 终端一。首次运行会自动启动本机服务
ostool run qemu

# 终端二。即使全局配置指向实验室，也明确查询本机
ostool job --server local://service/ list
ostool job --server local://service/ status JOB_ID
ostool job --server local://service/ log JOB_ID
```

需要中止时执行 `ostool job --server local://service/ cancel JOB_ID`，再查询状态。`canceling` 表示已收到请求。最终状态可能是成功、失败、超时或取消。检查 `error` 和 `cleanup_error`，避免把“任务已结束”当成“板卡已空闲”。axloader 接受交接也不能单独证明内核启动成功，仍应核对客户系统的输出。

CLI 和 SDK 通过 REST 查询状态或请求取消，通过 WebSocket 传输终端输入和输出。网页通过 SSE 接收状态更新。遇到断线或事件缺失时，界面需要重新同步快照。完整接口见[后端服务 API](api.md)。

每个实例在内存中最多保留 128 条任务记录，只淘汰已结束的任务。每条日志保留最后 256 KiB。`bytes` 表示累计字节数，`log_truncated` 为真时，日志开头已被截断。需要长期保存的证据请在记录淘汰或服务关闭前导出。

| 服务命令 | 用途 |
| --- | --- |
| `ostool service status` | 查询本机服务，不会启动已停止的服务 |
| `ostool service start` | 提前启动后台服务。并发首启由当前用户状态目录下的实例锁协调 |
| `ostool service run` | 在前台运行，便于排查启动问题 |
| `ostool service stop` | 停止接收新任务并等待清理。升级前先结束活动会话，再停止旧服务 |

## 从现有项目迁移

保留原有 `.build.toml`、`.qemu.toml` 和 `.uboot.toml`。已有 HTTP(S) 地址仍指向原服务器。新全局配置默认使用以下设置。

```toml
[board]
server = "local://service/"
auth_mode = "disabled"
```

从实验室切回本机时删除原有 `port` 覆盖。如果只想临时使用本机，传入 `--server local://service/` 即可，项目和全局配置中的远端端口与 OAuth 设置不会随之继承。项目文件显式选择本机时也不继承全局远端设置。同一层配置不能同时指定本机地址和端口。`disabled` 只关闭远端 OAuth，本机凭证始终必需。首次保存已有配置时会保留 `config.toml.bak`。对 `board run`，命令行参数优先于项目 `.board.toml`，项目设置优先于全局配置。

使用实验室时，将 `server` 改为实际地址。经 OAuth 网关访问时使用 `https://lab.example.org/` 这类地址并设置 `auth_mode = "required"`。仅在隔离、受信的局域网里使用关闭 OAuth 的 HTTP 服务。限制管理接口的网络访问范围，升级服务器和网关以转发[新增接口](api.md)，包括 U-Boot WebSocket。详见[服务器部署说明](../ostool-server/README.md)。

### 登记一块本机板卡

先执行 `ostool device scan`，核对设备身份和具体串口接口。COM 编号或 tty 路径可能变化。下例是登记文件 `board.toml`，与项目运行参数文件 `.board.toml` 用途不同。将示例序列号和板型替换为实际值。

```toml
id = "desk-1"
board_type = "my-board"
[serial]
baud_rate = 115200
[serial.key]
kind = "serial_number"
value = "REPLACE_WITH_VERIFIED_SERIAL_NUMBER"
[power_management]
kind = "manual"
[boot]
kind = "uboot"
use_tftp = false
```

```sh
ostool board setup board.toml
ostool board run --server local://service/ --board desk-1 --wait-timeout 60s
```

`manual` 表示手动供电。项目指定的复位和关机命令在租约内执行，工作目录为项目目录，每条命令限时 60 秒。运行陌生项目之前应先检查这些命令。

U-Boot 未配置网络时使用 YMODEM。选择网络接口且未设置 `net.tftp_dir` 时，Local 仅在本次传输期间通过该接口提供当前 FIT，要求 UDP 69 端口空闲且当前用户有权限绑定。使用已有系统 TFTP 服务时显式设置 `net.tftp_dir`。Local 不安装或重配系统服务。

## 迁移本机开发板和 DTB

Local 将开发板、DTB 元数据和内容以及会话历史存入用户状态目录的 `ostool.sqlite3`。首次启动时自动建库。重启时未结束的会话会记为 `server_interrupted`，硬件隔离记录独立保留。若发现旧的板卡 TOML 或 DTB 文件且尚未建库，先执行一次离线导入。项目的 `.board.toml`、`.uboot.toml` 和全局 CLI 配置留在原处，不由导入工具转换。

先结束任务，执行 `ostool service stop` 并备份整个状态目录。以下示例在 Linux 仓库根目录执行。若使用自定义目录，将 `root` 设为同一绝对路径。没有 DTB 目录且没有板卡引用 DTB 时可省略 `--dtb-dir`。Local 会导入该目录下所有 `.dtb` 文件。若只有 DTB，将 `--board-dir` 指向空目录。

```bash
root="${OSTOOL_SERVICE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/ostool/service}"
cargo build -p ostool-server --bin ostool-server-migrate-boards
target/debug/ostool-server-migrate-boards --sqlite "$root/ostool.sqlite3" \
  --board-dir "$root/boards" --dtb-dir "$root/dtbs" --dry-run
```

试运行以只读方式检查已有库，目标文件不存在时在内存中校验。检查输出后去掉 `--dry-run` 再执行一次。相同记录跳过，ID、MAC、文件内容冲突或引用失效会中止整批导入，源文件保留。用 `ostool board local` 核对清单。后续修改通过 CLI 或 Studio 完成。SQLite 文件应保存在控制器所在主机的本地磁盘上。

## SDK、TGOSKits 和 Studio

直接在 Rust 中通过 `AppState` 创建会话时，需引入 `ostool_service::SessionHost` 或 `ostool_server::SessionHost`。

只需要客户端时，启用 `ostool-service` 的 `client` 特性，调用 `ostool_service::client::BoardServerClient::connect(endpoint).await`。这种构建不引入 Axum、原生串口驱动、TFTP 服务或 Web UI。使用完整的 ostool 库时，也可从 `ostool::board::client` 访问同一客户端。独立 SDK 程序需要自动启动 Local 时，请将 `ostool` 可执行文件放入 `PATH`。

TGOSKits 的 axbuild 可继续使用 `fetch_board_types_endpoint` 和 `acquire_board_session_endpoint`，通过更换服务地址选择本机或实验室。调用 `retain_session` 保留本机会话，结束时用 `delete_session` 主动释放。使用 `jobs`、`job`、`job_log` 和 `cancel_job` 管理任务。建议自动化程序一并记录服务地址、会话 ID、任务 ID、构建版本、设备身份和测试结果。

安装可选的 Studio 时，将 `ostool-studio` 压缩包内容解压到可执行文件旁或用户状态目录下的 `studio` 目录，确认存在 `studio/index.html`、`studio/admin/index.html` 和 `studio/assets/`。也可按 [CI 声明的版本](../.github/workflows/check.yaml) 构建 `ostool-server/webui`，复制 `ostool-server/web/dist` 下的内容。执行 `ostool studio`，在 60 秒内用浏览器打开打印出的私有文件。页面用一次性票据换取当前标签页的访问权限，最长有效期为 8 小时。实验室服务嵌入同一份界面。详见[管理界面与事件协议](admin-ui.md)。

## 异常退出后如何恢复

Linux 的状态目录为 `$XDG_STATE_HOME/ostool/service`，默认是 `~/.local/state/ostool/service`。Windows 使用 `%LOCALAPPDATA%\ostool\service`。可通过绝对路径 `OSTOOL_SERVICE_DIR` 隔离实例。目录只允许当前用户访问，Unix 权限为 `0700`。不要分享 `endpoint.json`、浏览器启动文件或浏览器存储内容。

Local 和 Lab 在操作硬件前把资源集合写入各自数据目录的 `recovery/`，确认清理后移除记录。异常退出后，服务不会自动重试上电、启动或 OTA 操作，也不会重新运行旧 QEMU 任务。

- 重启时，服务重新取得未确认资源的主机锁并隔离这些资源。其他独立设备仍可使用。
- 服务停机期间无法持锁。如果其他服务已经取得冲突的锁，服务会拒绝启动并指出恢复文件。先与当前使用者确认设备归属。
- 人工恢复时，先停止服务，核对资源 ID、实际接口、电源状态和未完成的启动操作。仅将已确认安全的记录移出 `recovery/` 并留档，再启动服务。移走记录不会复位设备。

## 不接实体板如何验证

准备 `qemu-system-aarch64` 并加入 `PATH`，在仓库根目录执行以下命令。Windows 的可执行文件名加上 `.exe`。

```sh
rustup target add aarch64-unknown-none
rustup component add llvm-tools
cargo build --locked -p ostool --bin ostool
python3 tests/local_service.py target/debug/ostool
```

[本机服务测试](../tests/local_service.py) 检查并发首启、任务成功、失败、超时、取消、再次运行和崩溃恢复。Linux 安装 `dtc` 并准备好实验室服务的前端构建环境后，还可以比较临时串口、已登记的本机板卡和实验室板卡。传入 `ostool-server` 时，先把 `OSTOOL_TEST_DATABASE_URL` 指向独立的测试 PostgreSQL 数据库。脚本会创建独立的测试 schema 并通过管理接口登记伪终端。

```sh
cargo build --locked -p ostool-server --bin ostool-server
python3 tests/uboot_service.py target/debug/ostool target/debug/ostool-server
```

[U-Boot 测试](../tests/uboot_service.py) 使用临时伪终端和 QEMU，发送 FIT 并检查成功和故意失败两种结果。只测本机时可以省略最后一个服务器参数。两套测试都不选择物理串口，不能替代实体板、电源和真实串口验收。

## 继续读源码

- [服务发现与启动](../ostool-service/src/lifecycle.rs)、[部署策略](../ostool-service/src/policy.rs)、[接口装配](../ostool-service/src/api/router.rs)
- [资源标识](../ostool-core/src/resource.rs)、[调度与租约](../ostool-core/src/scheduler.rs)、[会话申请](../ostool-service/src/runtime.rs)、[会话释放](../ostool-service/src/release.rs)
- [QEMU 运行与取消](../ostool-service/src/jobs.rs)、[任务记录](../ostool-core/src/job.rs)、[U-Boot 事务](../ostool-service/src/uboot.rs)、[axloader 启动](../ostool-service/src/axloader.rs)

## 项目工作台接入

`ostool board schema` 返回实体板的 JSON Schema，`ostool board local` 只查询当前用户的本机服务。登记时用 `ostool board local --create` 从标准输入读取一份 JSON 配置，更新时用 `ostool board local --update ID`，板卡 ID 必须与原记录一致。更新时在完整配置里加入 `expected_revision` 和 `expected_incarnation`，取值来自开始编辑时清单或详情中的 `revision` 和 `incarnation`。例如，版本为 3 的记录需要附上 `"expected_revision": 3` 以及对应的身份标识。冲突后保留草稿并核对最新配置，再决定如何合并。两种写入都经过现有服务的权限与资源检查。

`ostool board types` 使用已有服务配置列出板型、标签、总数和空闲数。可用 `--server` 显式选择服务。项目工作台不需要读取租约人员信息。

## 会话收尾与本机视图

会话任务停止、按电源策略恢复开发板并清除实际文件后，调度器原子记录完成时间和会话标识。历史记录、文件元数据及关联的即时租用在同一事务内收尾。同步失败时，管理页显示“会话记录待同步”，该板暂不接受新会话。重启时先补写已确认的记录，再处理未正常结束的会话。强制结束保留硬件隔离，记录补写不会解除隔离。

Studio 和 Lab 共用会话历史分页、删除已结束记录、网络接口和上传配置。Studio 只允许修改本机网络和上传参数，不能修改审计策略、账号限额或开启 TFTP 监听。管理入口、设备监听、数据库等启动项修改后需重启。历史和设置更新沿用管理事件流通知查询缓存刷新。

### 交互式 QEMU 桌面

工作台先按原流程配对，读取作业的 `streams` 字段。服务端提供三种 WebSocket，路径是 `/jobs/{id}/stream/{kind}`。连接由已配对的本机代理发起，沿用工作区和会话有效期。浏览器无需获取 ostool 的配对凭据。

| kind | 内容 | 使用条件 |
| --- | --- | --- |
| `rfb` | 只读 RFB 3.8，供 noVNC 增量显示 | 默认可用，仅连接作业私有 Unix 套接字 |
| `input` | 按顺序传送原有 JSON 控制动作，断开后释放按键 | 先发送 `claim`，后续动作携带返回的 token |
| `rtc` | 浏览器发送仅接收视频的 SDP offer，服务返回 answer，连接持续到观看结束 | 显式配置内网地址和可用的 H.264 VAAPI 编码器 |

任一已授权的流保持连接时，服务都会计入观察时间，即使桌面静止也无需额外轮询。连接随作业结束或配对会话到期关闭。最后一条流关闭后，如果没有其他观察请求，五分钟后清理作业。观看不会续订键鼠控制权。

#### 接管与交还

1. 发送 `{"type":"claim"}`。成功时返回 `token` 和有效期 `lease_ms`，当前为 5000 毫秒。令牌仅属于本次连接，重连要重新接管。
2. 操作和续约均携带令牌。无操作时建议每 1.5 秒发送一次 `{"type":"heartbeat","token":"<token>"}`。成功响应为 `{"ok":true}`。
3. 离开页面或切换设备时发送 `{"type":"release","token":"<token>"}`。断开、到期或画面尺寸改变时服务也会释放按住的键和鼠标按钮。

输入被拒时，同一连接可以继续使用。服务按发送顺序逐条应答，例如 `{"error":"control_lost","status":409}`。内置控制台使用相同的错误代码显示原因。

| 错误代码 | 客户端处理 |
| --- | --- |
| `control_busy`、`display_not_ready` | 留在旁观模式，待其他人交还或画面就绪后再接管 |
| `control_lost`、`display_changed` | 丢弃旧令牌和排队的输入，刷新画面尺寸与 generation，重新接管 |
| `invalid_input`、`input_busy` | 检查按键和按钮名称，合并高频移动，避免重放按键 |
| `session_ended` | 关闭连接并刷新作业列表 |

#### 视频连接

需要视频时，在启动本机服务前设置 `OSTOOL_RTC_IP` 为宿主指定的 RFC 1918 IPv4 地址。服务只在收到配对请求后绑定该地址上的临时 UDP 端口，最多同时四路。使用 ICE Lite，无公共 STUN 或 TURN。请在受信任的内网使用。SSH 转发承载网页、信令、输入和 RFB。WebRTC 视频直达浏览器，不经过 SSH。停止观看后对应套接字和 FFmpeg 子进程随连接释放。未设置地址时无 UDP 监听。

客户端应在 5 秒内完成 offer 与 answer 交换。服务随后最多等待 8 秒建立传输和视频轨道，成功后才启动 FFmpeg。信令 WebSocket 在观看期间保持打开，额外消息不会启动新一轮协商。连接断开、协商超时或编码器退出时释放资源。

编码要求 FFmpeg 支持 `h264_vaapi` 及 `h264_metadata`，服务用户需要能访问 `OSTOOL_RENDER_NODE` 指定的渲染设备，默认路径为 `/dev/dri/renderD128`。协商、编码或网络失败时，工作台可直接切换到 RFB。旧客户端仍可按需读取 PNG 快照。

`manual_desktop_v1` 表示服务允许交互式 x86_64 UEFI 图形方案省略启动检查。首帧后允许接管，保留失败日志匹配、显式停止和五分钟无人观察清理。工作台持续观察期间无固定半小时上限。带启动检查的作业继续等待检查通过，并沿用原超时。
