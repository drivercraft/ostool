# `ostool` 后端服务 API

`ostool-server` 提供本地版和公网版，二者共用数据库访问层和 Board REST / 串口 WebSocket 契约：

- `local` 使用 HTTP 免登录，不启用用户、租赁分配或审批；`public` 使用 HTTPS，强制登录、角色权限和租赁授权。认证由 `OSTOOL_EDITION` 决定，请移除已停用的 `OSTOOL_AUTH_ENABLED`，否则启动检查会失败。
- CLI 保留手动 `auth_mode`：本地版配置 `"disabled"` 后直接使用；公网版配置 `"required"` 和 HTTPS，通过 OAuth Device Authorization 或 PAT 登录。
- 本地管理后台免登录；公网管理后台与前台有独立登录界面和浏览器 Cookie。

CLI 只调用 OAuth、Board REST 和串口 WebSocket。公网管理 API `/api/v1/admin/...` 要求后台管理员身份，CLI 凭据不能调用这些接口；本地设备管理 API 免登录，账号、角色、租赁及审批接口不启用。

### 两种部署共用的契约

两版使用同一组 Board API 路径、HTTP 方法、请求字段、成功状态码和响应结构，包括板型发现、会话创建/心跳/释放、启动配置、文件操作、电源控制及串口 WebSocket。公网只返回当前用户有权使用的设备，并校验会话归属和租赁期限；这不会改变 API 结构。

| 部署 | CLI 配置 | Board HTTP / WebSocket | 管理后台 |
| --- | --- | --- | --- |
| `local` | `auth_mode = "disabled"`，HTTP | 不发送 Token，直接使用 | 免登录 |
| `public` | `auth_mode = "required"`，HTTPS | 登录后携带 Bearer Token，WebSocket 使用 WSS | 独立管理员登录 |

`auth_mode` 只控制客户端是否发送凭据，不改变服务器的部署版本或鉴权规则。公网版即使收到 `disabled` 客户端的请求，也会返回 `401`，不会开放匿名板卡访问。`GET /api/v1/auth/config` 在两版均可匿名读取，`enabled` 分别为 `false` 和 `true`；客户端不据此自动切换 `auth_mode`。

CLI 凭据的 `board:operate` scope 仅允许 Board REST、会话文件及串口操作；不允许读取或修改个人账号、创建令牌或管理登录设备。仅有 `offline_access` 的凭据不授予板卡操作权。登录页需要用户明确确认自己发起了设备登录并核对终端验证码。

### 公开设备目录和租赁授权

`GET /api/v1/site/devices` 在两种版本中均允许匿名访问，返回全部已配置设备（包括禁用设备），每项仅含 `id`、`board_type`、`tags`、`disabled`。网站 `/devices` 以卡片展示，访客通过 `/api/v1/site/events` 订阅 `device_catalog` 更新，登录用户通过个人事件流接收相同的公开变更通知。禁用设备不可申请租赁。

公网版普通用户登录后申请租赁，管理员审批后与后台直接新增租赁一样写入 `board_rentals`。申请本身不占用设备。有效时段为 `[starts_at, ends_at)`；尚未开始、已到期或取消的租赁不授予使用权。CLI 的板型发现仅返回当前获分配设备，建立的会话通过 `session_owners.rental_id` 绑定正式租赁；心跳不能超出租赁结束时间。所有会话 API、串口升级、会话文件下载都校验当前身份和租赁归属；其他用户访问返回 404，无凭据返回 401。管理员账号有完整板卡访问权限。

取消、缩短租赁或到期会停止相关运行会话；撤销 OAuth 登录或 PAT 会关闭现有串口连接并释放设备（凭据复核最多间隔 5 秒）。OAuth 刷新属于同一登录族，不应中断正常串口连接；如果该登录族没有新的有效 access token，现有串口也会在 5 秒内关闭。

用户 HTTPS 与设备内网分离。axloader 支持设备内网 HTTP 和可选 v7 UDP 发现；固定 HTTP 地址须为内网 IP。HTTPS、独立凭据和证书为支持这些能力的设备保留，凭据加密入库，不返回 CLI。
两种模式均可显式启用当前 v7 UDP 发现和只读 TFTP；公网版 TFTP 必须绑定明确的设备内网 IP，旧 loader 回调不恢复。设备下载使用 60 秒、绑定单个文件的凭据；
用户 token 不注入板上命令。可选吞吐测试入口也要求认证，并只允许回环监听，由 HTTPS 网关转发。

服务地址来自全局或项目配置中的 `board.server`（完整 URL，可包含路径前缀），可被命令行 `--server` 覆盖；可选的 `board.port` 或 `--port` 用于覆盖 URL 中的端口。`auth_mode = "required"` 时该地址指向认证后端，OAuth 和受认证的 Board API 共用这个 Base URL。为兼容旧的局域网配置，`board.server` 为裸 IPv4 或 IPv6 地址时客户端自动补为 `http://`。基线版本写出的 `board.server_ip` / `board.port` 也会在读取时迁移为 `board.server` / `board.port`，下一次保存配置时只写新格式；无 scheme 的主机名不支持。

客户端会先把 Base URL 规范化为以 `/` 结尾，再将 HTTP 和 OAuth 接口路径追加到该路径。本文为简洁起见把接口写成 `/api/...` 或 `/oauth/...`；这些是相对于 Base URL 的接口标识，不表示实际请求必须位于域名根目录。例如 Base URL 为 `https://board.example.com/webapp/ostoolmanagephp/` 时，创建会话的实际 URL 是 `https://board.example.com/webapp/ostoolmanagephp/api/v1/sessions`。

- `auth_mode = "required"` 时，`board.server` 必须使用 HTTPS，Board REST 请求和串口 WebSocket 握手携带下文描述的 Bearer Token；OAuth Device Authorization、Token 和撤销请求不携带该 Header；
- `auth_mode = "disabled"` 用于本地版，HTTP 请求和 WebSocket 握手均不携带凭据；无需执行 `ostool login`。

## 网络吞吐测试 API

`ostool-server` 默认关闭网络吞吐测试。启用后，专用 HTTP 监听器只绑定回环地址，默认使用 `127.0.0.1:3000`。它沿用部署版本的认证策略，公网版通过 HTTPS 网关访问并要求登录。该端口只提供原始 HTTP 流测试，不兼容 iperf2 协议。`ostool` CLI 的 `board.server` 仍指向管理服务。

### 测试生命周期

`POST /v1/tests` 创建一个随机 `test_id`，上传和下载各有独立结果，可以使用同一 ID 同时传输。每个方向只能启动一次；开始后不能用同一 ID 重试该方向。`GET /v1/tests/{id}` 返回两个方向的状态和计数。状态依次从 `not_started` 进入 `running`，随后成为 `completed`、`canceled`、`timed_out` 或 `failed` 之一；连接中断、传输错误和超时仍保留可查询的终态。

创建 ID 不占传输并发名额；首次启动上传或下载时才申请，默认最多允许 64 个 ID 同时传输，同一 ID 的双向流只占一个名额。第 65 个并发传输请求立即返回 `429`，该方向仍保持 `not_started`，可以稍后重试。默认传输时限为 3600 秒；未开始的记录 10 分钟过期，最后一个运行方向结束后记录保留 1 小时。内存中最多保留 4096 条记录，满额时优先清除最旧的结束记录。记录不写入磁盘，服务器重启后不再可查询。

在服务端 `.env` 中按需启用并重启服务。监听端口不能与管理端口相同，并发上限和时长必须为正数。

```dotenv
OSTOOL_NETWORK_TEST_ENABLED=true
OSTOOL_NETWORK_TEST_LISTEN_ADDR=127.0.0.1:3000
OSTOOL_NETWORK_TEST_MAX_ACTIVE=64
OSTOOL_NETWORK_TEST_MAX_DURATION_SECS=3600
```

### 请求与响应

上传请求体按网络到达的块计数并丢弃，不落盘或整体缓存在内存中。下载响应为 `application/octet-stream`，`bytes=N` 生成指定字节数，`duration_secs=N` 持续到指定时长，两种参数只可选择其一且 `N` 必须为正数；指定时长必须在配置的传输时限内，下载流受 TCP 背压控制。两方向均不设置固定的总字节数上限，计数采用 `u64`。按时长下载时，最终实际字节数需要在传输结束后查询结果。

| 方法与路径 | 成功响应 | 用途 |
| --- | --- | --- |
| `GET /healthz` | `200 OK` | 检查专用监听器是否响应 |
| `POST /v1/tests` | `201 Created`，`{"test_id":"..."}` | 创建测试 ID |
| `PUT /v1/tests/{id}/upload` | `200 OK`，方向结果 JSON | 上传原始请求体，结束后返回计数与吞吐率 |
| `GET /v1/tests/{id}/download?bytes=N` | `200 OK`，原始字节流 | 下载指定字节数 |
| `GET /v1/tests/{id}/download?duration_secs=N` | `200 OK`，原始字节流 | 在指定时长内持续下载 |
| `GET /v1/tests/{id}` | `200 OK`，测试结果 JSON | 查询上传和下载状态 |

结果包含 `test_id` 以及 `upload`、`download` 两个方向对象。每个方向的 `status`、`bytes`、`elapsed_ms`、`bits_per_second` 和 `error` 分别表示状态、服务端处理的字节数、耗时、平均吞吐率及错误；未开始时耗时和吞吐率为 `null`，无错误时 `error` 为 `null`。下载方向的服务端字节数表示已生成的响应体字节；连接中断时客户端实际收到的字节数可能更少，应以客户端收到的数据量核对。上传的 `200 OK` 结果使用同一方向对象格式。

| HTTP 状态 | 原因 |
| --- | --- |
| `400 Bad Request` | 查询参数缺失、冲突或取值无效 |
| `408 Request Timeout` | 上传达到最长运行时限；服务端保留 `timed_out` 结果 |
| `404 Not Found` | 测试 ID 不存在或记录已过期 |
| `409 Conflict` | 同一测试 ID 的同一方向已启动 |
| `429 Too Many Requests` | 启动传输时并发名额已满，或创建 ID 时记录容量已满且没有可淘汰的结束记录 |

上传超时时，连接仍在时返回带 `timed_out` 错误码的 `408` JSON。指定字节数的下载若达到最长运行时限，则已开始的响应体中断，不能再返回新的 HTTP 状态码；使用 `GET /v1/tests/{id}` 可查询 `timed_out` 终态。按时长下载到期属于正常完成。客户端主动断开时也可能收不到错误体，应查询记录。普通开发板会话文件的 `PUT /api/v1/sessions/{session_id}/files` 仍在管理监听器上，继续受它自身的上传大小限制。

### 使用 curl 测试

先创建测试 ID，再把响应中的 UUID 填入 `test_id`。以下命令分别上传和下载 1 GiB，下载文件在客户端丢弃；上传结果直接打印，随后查询双向结果：

```bash
base=http://10.3.10.194:3000
curl -fsS -X POST "$base/v1/tests"
test_id='UUID_FROM_POST_RESPONSE'
dd if=/dev/zero bs=1M count=1024 status=none | curl -fsS -T - "$base/v1/tests/$test_id/upload"
curl -fsS "$base/v1/tests/$test_id/download?bytes=1073741824" -o /dev/null
curl -fsS "$base/v1/tests/$test_id"
```

全双工测试在同一 ID 下并发启动两个请求，各方向各有自己的计数和终态。先创建新 ID 并替换占位符；下面的下载以 30 秒为目标时长，`wait` 可分别检查两个 `curl` 进程的退出状态：

```bash
curl -fsS -X POST "$base/v1/tests"
test_id='UUID_FROM_NEW_POST_RESPONSE'
dd if=/dev/zero bs=1M count=1024 status=none | curl -fsS -T - "$base/v1/tests/$test_id/upload" &
upload_pid=$!
curl -fsS "$base/v1/tests/$test_id/download?duration_secs=30" -o /dev/null &
download_pid=$!
wait "$upload_pid"
wait "$download_pid"
curl -fsS "$base/v1/tests/$test_id"
```

每个方向只能启动一次，第二次示例因此必须使用新 ID。原始流接口无需专用客户端，标准 `curl` 即可发起和查询；这不改变已有 iperf2 服务或板卡测试。

## 通用认证规则

公网版使用 `auth_mode = "required"` 时，所有下列 board HTTP 请求和串口 WebSocket 握手均携带：

```http
Authorization: Bearer <access_token>
```

Access Token 选择规则：

1. `OSTOOL_BOARD_ACCESS_TOKEN` 非空时优先使用；该值不保存也不刷新；
2. 否则读取当前 endpoint 保存的一条本地凭据：PAT 直接使用，OAuth Access Token 剩余有效期超过 60 秒时直接使用；
3. OAuth Access Token 剩余有效期不超过 60 秒时，使用保存的 Refresh Token 刷新后再发送请求。

HTTP 客户端不跟随重定向。认证模式下，绝对 WebSocket URL 必须使用 Base URL 对应的 WebSocket scheme（HTTP 对应 `ws`，HTTPS 对应 `wss`），并与 Base URL 使用相同的 host 和有效端口。

## 命令索引

表中未写全的会话路径均以 `/api/v1/sessions/{session_id}` 为前缀。

| 命令 | 基本功能 | `auth_mode = "required"` 时的行为 | 涉及 API |
| --- | --- | --- | --- |
| `ostool login [--server URL] [--port PORT]` | 发起浏览器 Device Authorization 登录。 | 保存 OAuth 凭据；未指定 `--server` 时使用全局 board 配置。 | `POST /oauth/device/code`；`POST /oauth/token`（Device Code 轮询） |
| `ostool login --with-token [--server URL] [--port PORT]` | 从标准输入导入 PAT。 | 保存 PAT；不刷新该 Token。 | 无网络 API |
| `ostool auth status [--server URL] [--port PORT]` | 显示当前 endpoint 的认证状态。 | 显示凭据类型、已知过期时间和 scope，不显示 Token。 | 无网络 API |
| `ostool logout [--server URL] [--port PORT]` | 退出登录。 | OAuth 凭据会尝试远端撤销；随后删除本地凭据。PAT 仅删除本地副本。 | `POST /oauth/revoke`（仅 OAuth） |
| `ostool board ls [--server URL] [--port PORT]` | 查询按类型聚合的可用开发板信息。 | 调用时携带 Bearer Token。 | `GET /api/v1/board-types` |
| `ostool board connect --board-type TYPE [--board-id BOARD_ID] [--server URL] [--port PORT]` | 请求服务端从指定类型中自动分配一块开发板，或指定一块开发板，并打开串口终端。 | REST 和 WebSocket 请求均携带 Bearer Token。 | `POST /api/v1/sessions`；`POST /api/v1/sessions/{session_id}/heartbeat`；WebSocket `/api/v1/sessions/{session_id}/serial/ws`；`DELETE /api/v1/sessions/{session_id}` |
| `ostool board run [--server URL] [--port PORT]` | 构建后请求服务端按 `.board.toml` 的 `board_type` 自动分配开发板并启动。 | REST 和 WebSocket 请求均携带 Bearer Token。 | 始终：`POST /api/v1/sessions`、`POST /api/v1/sessions/{session_id}/heartbeat`、`DELETE /api/v1/sessions/{session_id}`。U-Boot：`GET /boot-profile`、`GET /serial`、`GET /tftp`、`GET /dtb`、`GET /dtb/download`、`PUT /files`、WebSocket `/serial/ws`。HTTP Boot：`GET /boot-profile`、`GET /serial`、可选 `PUT /http-boot/files`、`PUT /http-boot/kernel`、WebSocket `/serial/ws`。 |

## OAuth Device Authorization API

本节身份接口仅由公网版提供，本地版返回 404。所有 OAuth 请求使用 `application/x-www-form-urlencoded`；CLI 的请求格式与既有设备授权协议一致。

### 基本原理

该流程是 OAuth 2.0 Device Authorization Grant，适用于 CLI、SSH 和无图形界面环境。它将浏览器中的用户登录与 CLI 获取 Token 分离，使 `ostool` 不接触用户密码，也不需要接收浏览器回调。

```mermaid
sequenceDiagram
    participant CLI as ostool CLI
    participant Auth as 认证服务
    participant User as 用户浏览器

    CLI->>Auth: POST /oauth/device/code
    Auth-->>CLI: device_code、user_code、验证地址、interval
    CLI->>User: 输出验证地址和用户码
    User->>Auth: 登录并确认授权
    loop 授权完成前，按 interval 轮询
        CLI->>Auth: POST /oauth/token（device_code）
        Auth-->>CLI: authorization_pending
    end
    CLI->>Auth: POST /oauth/token（device_code）
    Auth-->>CLI: access_token、refresh_token
```

第一步只创建短期授权请求：`device_code` 供 CLI 轮询使用，不应展示给用户；`user_code` 用于浏览器授权。用户完成登录和授权前，`/oauth/token` 返回 `authorization_pending`，客户端按服务端给出的轮询间隔继续等待。登录成功后，后续续期仅使用 Refresh Token 调用 `/oauth/token`，不再重新执行设备授权流程。

### 获取设备登录码

```http
POST /oauth/device/code
Content-Type: application/x-www-form-urlencoded

client_id=ostool-cli&scope=board%3Aoperate+offline_access
```

响应至少应包含：

```json
{
  "device_code": "opaque-device-code",
  "user_code": "ABCD-EFGH",
  "verification_uri": "https://board.example.com/activate",
  "verification_uri_complete": "https://board.example.com/activate?user_code=ABCD-EFGH",
  "expires_in": 600,
  "interval": 5
}
```

`verification_uri_complete` 可选；未返回 `interval` 时，客户端默认每 5 秒轮询。

### 使用设备登录码换取 Token

```http
POST /oauth/token
Content-Type: application/x-www-form-urlencoded

grant_type=urn:ietf:params:oauth:grant-type:device_code
&device_code=<device_code>
&client_id=ostool-cli
```

客户端在 `expires_in` 期间按 `interval` 轮询。`authorization_pending` 必须作为非 2xx OAuth 错误响应返回，客户端会继续轮询；`slow_down` 同样必须作为非 2xx OAuth 错误响应返回，客户端会将轮询间隔增加 5 秒。成功的 2xx 响应必须包含下文的完整 Token 字段。

### 刷新 Access Token

```http
POST /oauth/token
Content-Type: application/x-www-form-urlencoded

grant_type=refresh_token
&refresh_token=<refresh_token>
&client_id=ostool-cli
```

当 OAuth Access Token 剩余有效期不超过 60 秒时调用。多个进程共享 Refresh Token 时，客户端会先获得本地跨进程锁，避免并发刷新。

### Token 响应

上述两个 `/oauth/token` 请求均要求返回：

```json
{
  "access_token": "...",
  "refresh_token": "...",
  "token_type": "Bearer",
  "expires_in": 900
}
```

`token_type` 必须为 `Bearer`，`expires_in` 必须为正数，`refresh_token` 必须非空。`scope` 为可选字段。服务端应在刷新时返回轮换后的 Refresh Token。

### 撤销 OAuth 会话

```http
POST /oauth/revoke
Content-Type: application/x-www-form-urlencoded

token=<refresh_token>
&token_type_hint=refresh_token
&client_id=ostool-cli
```

执行 `ostool logout` 时调用。客户端将 HTTP 2xx 和 404 都视为成功；其他错误只会输出警告，随后仍删除本地凭据。

### OAuth 错误响应

认证客户端尝试解析：

```json
{
  "error": "invalid_grant",
  "error_description": "optional detail"
}
```

刷新时若错误包含 `invalid_grant` 或 `invalid_token`，客户端删除本地 OAuth 凭据并要求重新登录。

## Management API

`ostool-server` 的管理页面位于 `/qcl`，页面使用同源的 `/api/v1/admin/...` 接口维护开发板、DTB、活动会话、TFTP 和服务器可编辑配置。除 DTB 上传使用原始字节外，请求和响应均使用 JSON。

公网版管理 API 检查管理员身份、后台登录来源和 CSRF 来源；后台操作不要求再次验证密码或 MFA，登录时的 MFA 策略仍生效。管理页面使用独立的 `/qcl/login`。网站 Cookie、普通成员、CLI OAuth 和 PAT 不能代替后台管理员登录。本地版管理页面和硬件 API 免登录，不提供用户、角色与租赁管理。部署时由 Caddy 提供 HTTPS，并限制 Rust 原始监听端口和设备端口的访问范围。

两种模式共用开发板 API 路径：公网版校验有效凭据、租赁和会话归属；本地版匿名使用空闲板卡，并保持互斥和释放。
公网用户入口保持回环地址，经 Caddy 提供 HTTPS，包含上传、文件下载和 WebSocket；私网来源不能跳过鉴权。
用户接口的下载 URL 使用公网 HTTPS 来源，不返回设备下载地址；启动配置、串口和 TFTP 响应不返回设备网地址、
宿主机串口路径或绑定标识。管理接口仍向已登录管理员提供维护设备所需的配置。
设置 `OSTOOL_HTTP_BOOT_LISTEN_ADDR` 与匹配的 `OSTOOL_HTTP_BOOT_BASE_URL` 后，设备下载使用独立内网 HTTP 监听上的 `/device-files/{file_id}?token=...`。该监听不注册用户/管理 API，仅提供短时单文件凭据下载。未配置时仍使用用户访问来源。
公网用户接口继续鉴权；服务器到设备的内网 HTTP、UDP 和只读 TFTP 不由用户接口的 HTTPS 模式禁用。UDP 来源只接受内网 IP；公网版 TFTP 不能绑定公网或通配地址。旧 poll 接口不恢复。

`GET /api/v1/sessions/{id}/boot-profile` 返回 `server_side_operations: true` 表示支持服务端编排。
`POST /api/v1/sessions/{id}/uboot/prepare` 接收可选命令数组、加载地址和 1–600 秒的超时，先于串口连接提交。
连接原有串口 WebSocket 后，`GET .../uboot/prepare` 等待准备完成，仅返回 `kernel_load_addr`、`fit_load_addr`、
`fdt_load_addr` 等 RAM 地址。客户端生成并上传 FIT 后，以 `POST .../uboot/boot` 提交会话内 `path` 和可选 `cmdline`。
`POST .../uboot/boot` 返回 `202` 表示已受理。传输期间客户端只显示 WebSocket 二进制进度。
服务端提交 `bootm` 后发送 `{"type":"opened"}`。客户端收到该控制消息后才开始交互、匹配内核输出并启动终端超时计时。
所有新增路径同样检查公网账号、会话归属和有效租赁，取消或断开连接会结束编排并释放设备。
`POST .../commands` 接收共享文件命令模板数组，只返回对应 UUID 数组。
串口控制消息 `{"type":"command","id":"UUID"}` 执行当前会话中注册的模板；变量仅在服务端展开。
命令内容通过设备串口发送，不会在宿主机 shell 执行。命令上限每会话 64 条、总计 64 KiB。
新客户端按能力字段选择此流程，连接未提供该字段的原有服务端时继续使用原有协议。

会话文件先限流接收到私有暂存，再以数据库事务提交元数据和内容块；释放会话会取消上传，提交前重新检查当前凭据与租赁。
单文件、会话、账号及全局容量，以及文件数、并发和超时在系统设置的网络与上传组中配置。
超出容量返回 413；并发限制返回 429 及 `Retry-After`；上传超时返回 408；会话结束返回 409。
同名覆盖按替换后的容量计费，失败不会覆盖已有文件。文件存储根目录不能在仍有会话时切换。
上传总时限默认 300 秒，覆盖接收、校验、发布等待及数据库提交；连续 15 秒无数据终止；下载同样采用流式传输和有界并发，并随会话终止。
设备配置可选 `reset_command`，用于断电后的基线恢复；失败会保留设备占用，避免分配给下一个用户。

### 接口索引

| 功能 | 方法与路径 |
| --- | --- |
| 管理概览 | `GET /api/v1/admin/overview` |
| 开发板列表与创建 | `GET /api/v1/admin/boards`；`POST /api/v1/admin/boards` |
| 单块开发板 | `GET /api/v1/admin/boards/{board_id}`；`PUT /api/v1/admin/boards/{board_id}`；`DELETE /api/v1/admin/boards/{board_id}` |
| 开发板电源状态 | `GET /api/v1/admin/boards/{board_id}/power-status` |
| 开发板租约状态 | `GET /api/v1/admin/boards/{board_id}/runtime-status` |
| 串口与网卡发现 | `GET /api/v1/admin/serial-ports`；`GET /api/v1/admin/network-interfaces` |
| axloader 设备发现 | `GET /api/v1/admin/loader-devices` |
| QEMU 虚拟设备 | `GET /api/v1/admin/virtual-devices`；`POST /api/v1/admin/virtual-devices`；`DELETE /api/v1/admin/virtual-devices/{device_id}` |
| DTB 列表与创建 | `GET /api/v1/admin/dtbs`；`POST /api/v1/admin/dtbs` |
| 单个 DTB | `GET`、`PUT`、`PATCH`、`DELETE /api/v1/admin/dtbs/{dtb_name}` |
| 会话历史 | `GET /api/v1/admin/session-history`、`DELETE /api/v1/admin/session-history/{session_id}` |
| 活动会话 | `GET /api/v1/admin/sessions`；`DELETE /api/v1/admin/sessions/{session_id}` |
| TFTP 配置 | `GET /api/v1/admin/tftp`；`PUT /api/v1/admin/tftp` |
| TFTP 状态与协调 | `GET /api/v1/admin/tftp/status`；`POST /api/v1/admin/tftp/reconcile` |
| 服务器配置 | `GET /api/v1/admin/server-config`；`PUT /api/v1/admin/server-config` |

### 管理概览

```http
GET /api/v1/admin/overview
```

成功返回 `200 OK`：

```json
{
  "board_count_total": 3,
  "board_count_available": 1,
  "disabled_board_count": 1,
  "active_session_count": 1,
  "board_types": [
    {
      "board_type": "OrangePi-5-Plus",
      "tags": ["arm64", "lab"],
      "total": 2,
      "available": 1
    }
  ],
  "tftp_status": {
    "provider": "builtin",
    "enabled": true,
    "healthy": true,
    "writable": true,
    "resolved_server_ip": "192.168.1.2",
    "resolved_netmask": "255.255.255.0",
    "root_dir": "/var/lib/ostool-server/tftp-root",
    "bind_addr_or_address": "0.0.0.0:69",
    "service_state": null,
    "last_error": null
  },
  "server": {
    "listen_addr": "127.0.0.1:2999",
    "data_dir": "/var/lib/ostool-server",
    "http_boot_public_base_url": null,
    "dtb_upload_max_mib": 10
  }
}
```

`board_count_total` 包含禁用开发板；`board_count_available` 只统计可分配的开发板，排除已禁用、资源被占用、电源操作未完成、预置 DTB 已禁用或会话记录待补写的板。`board_types` 与公开的开发板类型接口使用相同聚合规则，不包含禁用开发板。`active_session_count` 不包含已进入 `releasing` 状态的会话。

### 开发板管理

```http
GET /api/v1/admin/boards
GET /api/v1/admin/boards/{board_id}
```

列表接口返回 `AdminBoardSummary` 数组，包含 `id`、`revision`、`incarnation`、`board_type`、`tags`、`disabled`、
`allow_instant_use`、`serial`、`network_identity`、`boot.kind`、`power_management` 摘要、
`created_at` 和 `updated_at`，不包含电源/恢复命令、备注和完整启动网络配置。
列表从同一数据库快照读取板卡、时间和预设 DTB 状态。查询失败或超时时回退到内存清单，两个时间字段均为 `null`。正常时间采用 RFC 3339，重命名保留创建时间。
`dtb_disabled` 为 `true` 表示预设已禁用，为 `false` 表示预设已启用或未绑定，为 `null` 表示已绑定但暂时无法确认。选择不存在的 DTB 返回 404，新增禁用引用或删除仍被引用的 DTB 返回 409。
单板接口返回一个带 `revision` 和 `incarnation` 的 `BoardConfig`，仅供已授权管理员维护当前设备。`revision` 从 1 开始递增，`incarnation` 在记录创建时生成并持久化，两者一起用于防止并发编辑覆盖旧记录。axloader 写入时将 `serial` 规范化为 `null`。读取手动串口配置时服务端会尝试解析串口稳定标识；解析成功后，`serial` 中会额外出现 `resolved_device_path` 和可选的 `resolved_usb_path`。

`GET /api/v1/admin/events?topics=board_editor&board_editor_id={board_id}` 订阅当前设备的变更通知。
收到 `board_editor` 时通过单板接口读取配置。完整配置不会进入事件缓存或历史重放。
创建和更新响应仍提供当前设备配置，以便保留编辑和保存行为。

快捷启用/禁用使用 `PATCH /api/v1/admin/boards/{board_id}`，请求体包含
`{"disabled": true, "expected_revision": 3, "expected_incarnation": "opaque-token"}`，其中版本来自列表或详情响应。
成功返回 `200` 和更新后的 `BoardConfig`。需要 `devices.manage`，服务端在库存锁内
校验调用方版本，只变更状态并沿用完整更新的空闲状态、串口、设备认证和资源校验。

创建时忽略版本字段。PUT 和 PATCH 在请求体中提交 `expected_revision` 和 `expected_incarnation`，DELETE（含强删）通过查询参数提交这两个字段。取值必须来自同一次读取的 `revision` 和 `incarnation`。改名保留原身份，删除后重建同名开发板会生成新身份。
缺少版本字段返回 `400 Bad Request`，记录不存在返回 `404 Not Found`，版本或身份不一致返回 `409 Conflict` 和 `board_revision_conflict`。客户端应保留草稿并重读详情，待用户确认重载或合并后再提交。

```http
POST /api/v1/admin/boards
PUT /api/v1/admin/boards/{board_id}
Content-Type: application/json

{
  "id": null,
  "expected_revision": 3,
  "expected_incarnation": "opaque-token",
  "board_type": "OrangePi-5-Plus",
  "tags": ["arm64", "lab"],
  "notes": "RK3588 development board",
  "disabled": false,
  "serial": {
    "key": {
      "kind": "usb_path",
      "value": "pci-0000:00:14.0-usb-0:2.1"
    },
    "baud_rate": 1500000
  },
  "power_management": {
    "kind": "custom",
    "power_on_cmd": "board-power OrangePi-5-Plus-1 on",
    "power_off_cmd": "board-power OrangePi-5-Plus-1 off"
  },
  "boot": {
    "kind": "uboot",
    "use_tftp": true,
    "dtb_name": "rk3588-orangepi-5-plus.dtb",
    "kernel_load_addr": "0x00280000",
    "fit_load_addr": "0x10000000",
    "bootm_addr": "0x10000000",
    "network_mode": "dhcp",
    "board_ip": null,
    "server_ip": null,
    "netmask": null,
    "gatewayip": null
  }
}
```

字段约束如下：

- 创建时 `id` 为 `null` 或空字符串，服务端自动选择首个可用的 `{board_type}-{number}`；指定的 ID 已存在时返回 `409 Conflict`。
- 更新时 `id` 为 `null` 保持路径中的 `board_id`，指定不同 ID 表示重命名。只有租约状态为 `idle` 的开发板可以更新或删除，否则返回 `409 Conflict`。
- `board_type`、串口 key、Custom 电源命令不能为空；配置串口时 `baud_rate` 必须大于 0。请求中的 `resolved_device_path` 和 `resolved_usb_path` 会被清除，由服务端重新发现。
- `serial.key.kind` 可为 `serial_number`、`usb_path` 或 `qemu`。`qemu` 的 value 是虚拟设备 ID。
- `power_management.kind` 可为上例的 `custom`，或中盛继电器配置：

  ```json
  {
    "kind": "zhongsheng_relay",
    "key": {"kind": "usb_path", "value": "pci-0000:00:14.0-usb-0:2.2"},
    "control": {"mode": "switch"}
  }
  ```

  启用内建虚拟板时也可使用 `{"kind":"qemu","virtual_device_id":"..."}`。此时 axloader 配置使用 `serial: null`，串口 provider 从电源取得，并配置相同虚拟设备的 MAC。

- `boot.kind` 可为上例的 `uboot`、`{"kind":"pxe","notes":null}`，或 `{"kind":"httpboot","serial_parameters":null}`。`httpboot` 是唯一现行 wire kind；`uefi_http`、`boot_arch` 及其他旧字段均按未知字段拒绝，不自动迁移、忽略或重写。`httpboot.serial_parameters` 是可选的宿主串口覆盖，包含 `baud_rate`、`data_bits`（7/8）、`parity`（`none`/`odd`/`even`/`mark`/`space`）、`stop_bits`（`one`/`one_point_five`/`two`）和 `flow_control`（`none`/`rts_cts`）；配置后优先于 axloader 本次上报，省略或为 `null` 时采用上报值，固件无法提供时采用 115200/8N1/无流控。物理宿主后端保存配置时只接受 `none`/`odd`/`even` 和 1/2 stop bits，`mark`/`space` 或 1.5 stop bits 会明确拒绝；覆盖必须与实际串口输出一致，否则身份帧无法绑定。
- 部署升级前必须人工修正旧 `boot_arch`、`uefi_http` 和已删除的 `loader_network.public_base_url`。服务端按当前格式解析错误，不增加迁移分支，也不删除无关历史文件。
- `httpboot` 板卡可在管理配置中设置 `boot.dtb_name`，指向设备树库中的文件。会话可通过 `X-HttpBoot-Dtb-Path` 指定本次启动的设备树。服务端先向支持 DTB 的 axloader 下发选定的树，再传输内核和归档。会话的 `boot-profile` 不返回此管理字段。
- `httpboot` 板卡必须提供 `network_identity: {"mac_address":"02:00:00:00:00:01"}`。MAC 会规范化为小写六字节冒号格式并在全部板卡配置中保持唯一；重复绑定返回 `409` 和错误码 `mac_already_bound`。`board_type` 始终由管理员填写，不根据 SMBIOS 或架构推断。
- U-Boot `network_mode` 可为 `dhcp` 或 `static_ip`。未启用 TFTP 或使用 DHCP 时服务端清除静态网络字段；使用 `static_ip` 时 `board_ip` 必填，所有已提供的网络字段必须是 IPv4 地址。`dtb_name` 必须符合单层 DTB 文件名格式，但创建或更新开发板时不会检查对应文件是否已经上传。

#### 中盛继电器按键模式

中盛继电器可选择 `control.mode: "switch"`（缺省，原有电源通断行为）或 `"power_button"`（模拟短按）。按键模式示例：

```json
{
  "kind": "zhongsheng_relay",
  "key": { "kind": "serial_number", "value": "relay-serial" },
  "control": {
    "mode": "power_button",
    "power_on_press_ms": 200,
    "power_off_press_ms": 200
  }
}
```

两个按压时长各自默认 200 ms，只接受 50–1000 ms 的整数；`switch` 只发送 `{"mode":"switch"}`，不得包含按键时长，未知字段也会被拒绝。旧配置省略 `control` 仍按 `switch` 读取，管理摘要的 `power_management` 同样包含 `control`。

按键动作没有真实电源反馈，实际电源状态始终按 `unknown` 理解；成功仅表示“按键动作完成”，不表示已开机或已断电。未知状态下的开机短按也可能关机。200 ms 只在当前 SE3588 Linux 环境验证：接入 Type-C 时关机可能自动再开，纯电池测试在 40 秒观察内保持关机。板上 Linux 需配置 `HandlePowerKey=poweroff` 并退出 `evtest --grab`；U-Boot 或自研 OS 未处理电源键时，不承诺正常关机。

服务器启动时对按键模式仅释放继电器，不执行按压；失败或取消会尝试释放，不重按。按键动作非幂等，使用同一 `request_id` 去重只在服务器当前进程内有效，重启后不可据此安全重放。CLI 现有开关机调用内部为每次动作生成一次 UUID，没有新增重启命令。

升级可读取不含 `control` 的旧 JSON；旧服务器回滚时不识别 `control`。旧版启动时会遍历全部板卡执行 Off，`disabled` 不能隔离按键板。回滚前必须先隔离继电器物理连接，或准备不含按键板的独立配置；不要删除生产记录。

创建成功返回 `201 Created` 和规范化后的 `BoardConfig`；更新成功返回 `200 OK`。删除请求通过查询参数提交详情或列表中的 `expected_revision` 和 `expected_incarnation`，成功返回 `204 No Content`：

```http
DELETE /api/v1/admin/boards/{board_id}?expected_revision=3&expected_incarnation=opaque-token
```

### 开发板状态与硬件发现

电源状态和租约状态是只读接口：

```http
GET /api/v1/admin/boards/{board_id}/power-status
GET /api/v1/admin/boards/{board_id}/runtime-status
```

响应示例：

```json
{
  "available": false,
  "powered": null,
  "last_action": null,
  "updated_at": null
}
```

```json
{
  "lease_state": "idle",
  "active_session_id": null,
  "last_release_error": null,
  "shared_resource_busy": false,
  "persistence_pending": false,
  "persistence_error": null,
  "updated_at": "2026-07-30T06:00:00Z"
}
```

当前 `ostool-server` 只用该接口确认开发板是否存在，尚未维护可查询的实时电源状态，因此对存在的开发板固定返回 `available: false`，其余三个字段为 `null`。响应模型为后续电源状态后端预留了 `powered`、`last_action` 和 `updated_at`；实现这些字段后，`last_action` 可为 `power_on` 或 `power_off`。`lease_state` 可为 `idle`、`using`、`releasing` 或 `error`。

`runtime-status` 接口和 `runtimes` 事件使用相同的状态字段。当其他开发板或操作占用了本板所需的共享串口、电源通道等资源时，`shared_resource_busy` 为 `true`，`lease_state` 反映占用方的状态，`active_session_id` 为 `null`。客户端在收到运行状态前应显示状态未知，避免误报空闲。

`persistence_pending` 表示会话收尾记录尚未持久化完成。若本机恢复凭据无法写入，服务会保留租约并通过 `persistence_error` 提示检查存储。凭据保存后，即使数据库暂时无法补写，已清理的设备也能退出释放流程。此时硬件可为 `idle`，该板仍不计入可用数量，按板型申请会选择其他可用板。补写成功后状态自动刷新。硬件故障由 `last_release_error` 单独报告。

管理后台通过 `GET /api/v1/admin/dashboard` 或 `dashboard` 事件读取 `operations.board_count_available`。此值与管理概览按相同规则计算，统计暂时不可用时返回 `null`。`operations.board_states.idle` 统计已启用且自身没有租约的开发板。共享资源被占用、预置 DTB 被禁用或会话记录待同步的板仍可能计入该值，因此判断可分配数量应使用 `operations.board_count_available`。

硬件发现接口读取服务器当前可见的串口和网络接口：

```http
GET /api/v1/admin/serial-ports
GET /api/v1/admin/network-interfaces
```

串口响应是如下对象的数组：

```json
[
  {
    "current_device_path": "/dev/ttyUSB0",
    "port_type": "usb",
    "label": "/dev/ttyUSB0 · USB Serial",
    "primary_key_kind": "serial_number",
    "primary_key_value": "ABC123",
    "usb_path": "pci-0000:00:14.0-usb-0:2.1",
    "stable_identity": true,
    "usb_vendor_id": 6790,
    "usb_product_id": 29987,
    "manufacturer": "QinHeng Electronics",
    "product": "USB Serial",
    "serial_number": "ABC123"
  }
]
```

无法发现的可选字段为 `null`。网络接口响应示例：

```json
[
  {
    "name": "eth0",
    "label": "eth0 · 192.168.1.2",
    "ipv4_addresses": ["192.168.1.2"],
    "netmask": "255.255.255.0",
    "loopback": false
  }
]
```

枚举失败时返回 `503 Service Unavailable`。

### axloader 发现与虚拟设备

```http
GET /api/v1/admin/loader-devices
```

返回当前内存探测表，包括永久/当前 MAC、原始 `arch` 字符串、`boot_epoch`、loader 版本、SMBIOS Type 1 摘要、最近出现时间、在线状态、冲突状态和实时解析出的 `bound_board_id`。10 秒未上报视为离线，记录保留 24 小时；绑定关系始终从板卡 TOML 按 MAC 计算，不单独持久化。Web UI 只为 `bound_board_id = null` 的设备提供“创建配置”；编辑页只读显示 axloader 上报架构，包括 `future-isa` 等未枚举名称，离线或未发现时显示未知。`arch` 不参与准入；MAC、`boot_epoch` 和串口身份正确时，离线准备的 Session/内核可等待设备上线后启动。

内建 QEMU 默认关闭。`OSTOOL_VIRTUAL_QEMU_ENABLED=true` 只开启功能。默认 systemd 服务没有进入网络命名空间的权限。仅在隔离的可信实验室中，按[内建 QEMU 虚拟板](axloader-network-control.md#3-内建-qemu-虚拟板)配置 `.env`、TAP 所有权和可选的服务权限。

启用后可管理真实 QEMU 进程：

```http
GET /api/v1/admin/virtual-devices
POST /api/v1/admin/virtual-devices
Content-Type: application/json

{"mac_address":"02:00:00:00:00:09"}

DELETE /api/v1/admin/virtual-devices/{device_id}
```

GET 返回 `{ "enabled": false, "devices": [] }` 或当前设备列表。POST 的 MAC 可省略，由服务生成本地管理、单播 MAC；成功返回 `201 Created`。虚拟设备可先绑定板卡配置，再完成网络发现或设备认证；绑定时仍校验虚拟设备 ID 与 MAC，管理接口不会注入探测记录。已被板卡配置引用的设备不能删除。

管理员在服务外使用 `virtual-lab up`、`virtual-lab status` 和 `virtual-lab down` 管理隔离网络。默认客户机网段为 `10.77.0.0/24`，服务端地址为 `10.77.0.1`。

### DTB 管理

```http
GET /api/v1/admin/dtbs
GET /api/v1/admin/dtbs/{dtb_name}
```

列表接口返回数组，单文件接口返回：

```json
{
  "name": "rk3588-orangepi-5-plus.dtb",
  "disabled": false,
  "size": 131072,
  "updated_at": "2026-07-30T06:00:00Z",
  "relative_tftp_path_template": "boot/dtb/rk3588-orangepi-5-plus.dtb"
}
```

创建 DTB 使用原始文件体：

```http
POST /api/v1/admin/dtbs
X-Dtb-Name: rk3588-orangepi-5-plus.dtb
Content-Type: application/octet-stream

<raw DTB bytes>
```

文件名必须是合法的单层名称，请求体不能为空且最大为 10 MiB。创建成功返回 `201 Created`；同名文件已存在时返回 `409 Conflict`。

更新接口可以重命名、替换内容或同时执行两者：

```http
PUT /api/v1/admin/dtbs/{dtb_name}
X-Dtb-Name: new-name.dtb          # 可选；省略则不重命名
Content-Type: application/octet-stream

<optional replacement bytes>
```

只重命名时允许空请求体；未提供 `X-Dtb-Name` 且没有替换内容时返回 `400 Bad Request`。重命名、可选的内容替换以及所有开发板 U-Boot 和 HTTP Boot 配置中的 `dtb_name` 引用更新在同一数据库事务中完成。目标名称被其他 DTB 占用时返回 `409 Conflict`，原文件和引用保持不变。成功返回更新后的 DTB 元数据。

```http
DELETE /api/v1/admin/dtbs/{dtb_name}
```

删除成功返回 `204 No Content`。仍被任一开发板引用时返回 `409 Conflict`，不存在时返回 `404 Not Found`。

DTB 默认启用，既有记录迁移后也保持启用。`PATCH /api/v1/admin/dtbs/{dtb_name}` 接收 `{ "disabled": true | false }`，要求 `dtbs.manage`，返回更新后的元数据；不存在返回 `404`。
禁用后不能在开发板表单中选用，服务端拒绝新绑定或启用仍引用该 DTB 的开发板（`409`），会话分配跳过引用禁用 DTB 的开发板；DTB 下载与缓存加载同样拒绝禁用文件（`409`）。
已有开发板引用保留，可将板卡禁用或改选其他 DTB。活动会话正在引用该 DTB 时不允许禁用或重命名，须先释放会话（`409`）。
重命名和替换内容保留禁用状态，重新启用后可继续使用。DTB 重命名会递增所有引用开发板的
`revision`，旧版本的板卡保存返回 `409 board_revision_conflict`。管理界面直接合并操作结果，
其他页面收到 `dtbs` 变更通知后刷新列表。

### 活动会话管理

```http
GET /api/v1/admin/sessions
```

成功返回 `200 OK`：

```json
{
  "sessions": [
    {
      "id": "f0ff8a82-6265-4534-a030-d01df7bc7eb9",
      "board_id": "OrangePi-5-Plus-1",
      "client_name": "ostool",
      "created_at": "2026-07-30T06:00:00Z",
      "last_heartbeat_at": "2026-07-30T06:00:05Z",
      "expires_at": "2026-07-30T06:00:15Z",
      "serial_connected": true,
      "state": "active"
    }
  ]
}
```

`state` 可为 `active` 或 `releasing`。管理端释放会话使用：

```http
DELETE /api/v1/admin/sessions/{session_id}
```

成功返回 `202 Accepted` 且没有响应体。释放是异步过程，期间会话可能继续出现在列表中并处于 `releasing`；不存在时返回 `404 Not Found`。

管理员可显式使用 `DELETE /api/v1/admin/sessions/{session_id}?force=true` 强制结束
失联、释放中或释放失败的会话，返回 `204 No Content`，重复请求同样返回 `204`。
服务先禁用开发板，再停止旧释放任务、关闭终端并等待会话清理。若本机无法写入恢复凭据，该板会保留租约并重试，其他开发板仍可编辑和申请。
历史以 `admin_forced` 结束并保留清理错误，开发板持久化为禁用，断电和恢复不视为已确认。
需要 `sessions.manage`；普通客户端 DELETE 的行为保持不变。

`DELETE /api/v1/admin/boards/{board_id}?force=true&expected_revision=3&expected_incarnation=opaque-token` 只允许强制结束仍处于 `using`
且拥有活动会话的开发板。释放完成后服务会再次核对设备、租约代次和持久化状态，若
期间设备发生变更则返回 `409`。处于 `error` 且没有活动会话的开发板可以删除清单，
但恢复 marker 会保留。待会话记录补偿、凭据写入失败、共享资源占用、释放中或恢复中
均拒绝删除，响应会带稳定的 `code`，例如 `board_persistence_pending`、
`board_persistence_error`、`board_shared_resource_busy`、`board_releasing` 和
`board_recovery_required`。除 `devices.manage` 外，公网版强删还要求
`sessions.manage` 和 `rentals.manage`。未带 `force` 的删除仍要求设备空闲且无未结束租赁。


### 硬件会话历史

硬件使用历史接口：`GET /api/v1/admin/session-history`。公网版仅管理员可访问；
本地版使用相同路径免登录访问，界面隐藏用户及租赁字段。参数为 `q`（会话、设备、板型、用户名或客户端的字面子串）、
`board`（精确设备 ID）、`state`（active/releasing/ended）、`reason`（结束原因）、
`from` / `to`（创建时间，RFC3339，含起点不含终点）、`page`（从 1 开始）和
`page_size`（1–100，默认 20）。响应包含 `items,total,page,page_size,query,active`。
历史字段包括 `session_id,board_id,board_type,user_id,username,rental_id,client_name`、
`created_at,last_heartbeat_at,expires_at,stop_requested_at,ended_at`，以及
`stop_reason,end_reason,release_failures,last_release_error`。身份字段为分配时快照。
结束原因包括 `client_released,admin_released,admin_forced,serial_closed,boot_failed,lease_expired,rental_revoked,`
`authorization_unavailable,server_shutdown,server_interrupted,session_dropped`。
未结束记录的 `ended_at/end_reason` 为 null。重启发现的遗留连接记为 `server_interrupted`，
其结束时间是发现时间，最后心跳更接近最后可确认的使用时间。删除账号或设备不会删除历史。

`sessions.manage` 可调用 `DELETE /api/v1/admin/session-history/{session_id}` 显式删除已结束历史，成功返回 `204`，不存在返回 `404`，未结束（包括释放中）返回 `409`。该操作仅删除历史记录，保留开发板、租赁和审计记录，不会释放活动会话。删除后通过 `session_history` SSE topic 更新分页列表。

后台通过 `topics=session_history` 订阅变更，收到通知后按当前筛选条件重新查询。
公开站点和个人工作台不接收此通知。

### TFTP 管理

两种模式支持只读 TFTP；公网版启用时须绑定明确的设备内网 IP，绑定公网或通配地址返回 400。U-Boot 按 `use_tftp` 选择网络加载或 YMODEM；选择 TFTP 后服务不可用会明确报错，不静默改用串口。用户文件 URL 与内网 TFTP 地址仍分离。
```http
GET /api/v1/admin/tftp
PUT /api/v1/admin/tftp
Content-Type: application/json
```

TFTP 和运行设置共用同一行及版本。GET 和 PUT 成功时都返回
`{tftp, active_tftp, restart_required, revision}`。`tftp` 和 `revision` 是同一份数据库快照，
供下一次编辑使用。`active_tftp` 表示本次启动采用的配置。两者规范化后存在差异时
`restart_required=true`，改回当前值将自动清除提示。运行健康状态需单独查询。

PUT 请求体为 `{"tftp": <TftpConfig>, "expected_revision": 1}`。
任一表单保存后，客户端都应重新读取另一表单并保留尚未提交的草稿。
版本不一致返回 `409 server_settings_revision_conflict`。以下是内置服务的 `tftp` 字段示例。

```json
{
  "provider": "builtin",
  "enabled": false,
  "root_dir": "/var/lib/ostool-server/tftp-root",
  "bind_addr": "127.0.0.1:69"
}
```

以下是系统服务 `tftpd-hpa` 的 `tftp` 字段示例。

```json
{
  "provider": "system_tftpd_hpa",
  "enabled": false,
  "root_dir": "/srv/tftp",
  "config_path": "/etc/default/tftpd-hpa",
  "service_name": "tftpd-hpa",
  "username": "tftp",
  "address": ":69",
  "options": "-l -s --map-file /etc/ostool-server-tftp.rules",
  "manage_config": false,
  "reconcile_on_start": true
}
```

systemd 部署脚本会安装 `ostool-server.service.d/10-tftp.conf`，允许服务写入已存在的 `/srv/tftp`。启用前请创建目录，授予 `ostool` 写权限，并确保 TFTP 用户可以进入该目录。使用自定义根目录时，在单独的 systemd 覆盖文件的 `[Service]` 段中加入 `ReadWritePaths=/实际根目录`，重新加载 systemd 并重启 `ostool-server`。启用外部 `tftpd-hpa` 时，通过校验的会话文件以 `0644` 发布，内置服务及停用状态下的数据库缓存文件保持 `0600`。

保存只校验配置、检查现有目录并更新数据库。服务不创建未来目录，不操作监听或外部服务。
已建立的会话、文件缓存、HTTP Boot 和 TFTP 地址继续使用本进程的配置。
请在会话结束后重启 `ostool-server`。启动时实际检查目录写入，启用内置服务时还要绑定端口，失败时退出并报告原因。
即使禁用 TFTP，上传和文件缓存仍需可写目录。详见[重启和离线恢复](admin-ui.md#tftp-offline-recovery)。

```http
GET /api/v1/admin/tftp/status
POST /api/v1/admin/tftp/reconcile
```

状态响应使用 `{"status": <TftpStatus>}` 包装，状态来自当前 provider。
`reconcile` 无请求体，有待重启配置时返回 `409 tftp_restart_required`。
其余情况下仅协调当前 provider，失败返回 `503`。自动托管的外部服务可在启动时
按 `reconcile_on_start` 协调。未托管的 `tftpd-hpa` 需要管理员核对配置和旧监听。

### 服务器配置管理

```http
GET /api/v1/admin/server-config
```

成功返回只读和可编辑配置：

```json
{
  "readonly": {
    "listen_addr": "127.0.0.1:2999",
    "data_dir": "/var/lib/ostool-server",
    "http_boot_public_base_url": null,
    "dtb_upload_max_mib": 10
  },
  "revision": 1,
  "editable": {
    "network": {
      "interface": "eth0"
    },
    "upload_limits": {
      "session_file_max_mib": 64
    }
  }
}
```

更新请求只接受可编辑部分，并提交 GET 响应中的 `revision`：

```http
PUT /api/v1/admin/server-config
Content-Type: application/json

{
  "expected_revision": 1,
  "network": {
    "interface": "eth0"
  },
  "upload_limits": {
    "session_file_max_mib": 64
  }
}
```

`network.interface` 必须是有 IPv4 地址的本机网卡或回环接口 `lo`，`session_file_max_mib` 必须大于 0。成功后配置立即持久化，并返回与 GET 相同的完整响应。版本不一致返回 `409 Conflict` 和 `server_settings_revision_conflict`。`readonly` 中的监听地址、数据目录、HTTP Boot 公网地址和 DTB 上传上限不能通过此接口修改。

## Board REST API

本节定义同一 Rust `ostool-server` 在本地版和公网版共用的开发板服务契约。两版使用统一的数据访问层，默认使用 SQLite，也支持 PostgreSQL；公网版校验身份和租赁使用权；本地版无需账号或租赁。这里覆盖 `ostool-server` 的全部公开、非管理 REST 接口。`ostool` 当前命令会使用会话文件上传；配置宿主 initramfs 时还会调用普通 HTTP Boot 文件上传。它不直接调用会话详情、会话文件列表/查询/删除和显式电源控制；这些仍属于公开 board 服务契约，其中显式电源控制也已有 `BoardServerClient` 方法。

axloader 只接入 v7。设备可通过固定 HTTP/HTTPS 地址或启用的内网 UDP 监听接入；原生 axloader HTTP 不需要证书或 Bearer。发现后核对设备状态中的 MAC 和 boot_epoch。设备 `GET /api/v1/status` 的 `protocol_version` 必须为 `7`；server→device 的 boot、serial、OTA mutation 统一携带 `X-Axloader-Protocol-Version: 7`。缺失、非数字或不等同于 7 时，设备端在解析请求体、写文件或修改事务前返回 `400`：`{"code":"unsupported_protocol","message":"axloader protocol 7 is required"}`。UART 身份帧仍是独立的 `AXLOADER-SERIAL/1` 格式。旧 poll/status 路由不存在，也不提供用于升级的旧协议桥接。

部署切换时先暂停新 session 和 OTA 任务，完成或取消活动旧 OTA 并确认设备退出 pending/trial；停止旧 server 后备份并人工整理板卡配置中的 `boot_arch`/`uefi_http`、删除 `loader_network.public_base_url`，同时备份数据库中的 OTA 记录并按当前 `boot_epoch` 形状整理 `ota-observations` 文档。用现有刷写/恢复方式安装 v7 axloader 和配套 CLI/server 后重新发现并验证。不要删除数据库中的 `ota-jobs`、镜像历史、板卡身份、电源配置或设备侧回滚记录。

服务器只保留 `GET /api/v1/sessions/{session_id}/loader-status` 查询 session 当前 boot 状态；响应中的 `boot_epoch` 在尚未关联设备时为 `null`。axloader 上报的 `arch` 是开放字符串，只用于诊断和 UI 显示。设备准入与关联核对永久 MAC、当前启动代次 `boot_epoch`、UART `serial_id` 和 binding，不再比较 arch。

服务器先从当前 UART 身份帧确认物理连线，以本次参数接管租约，再通过网络 continue 和 `X-Serial-Binding` 放行启动。设备 `POST /api/v1/boot/jobs` 创建事务返回 `201`，相同清单重试返回 `200`，冲突清单返回 `409`。清单仅包含 `boot_id`、kernel 长度/SHA-256、可选 initramfs 长度/SHA-256 和可选 cmdline；不传 `arch`、`image_format` 或 `entry_symbol`。内核与 initramfs 四种有/无组合均有效。服务器仅做 session 路径、长度、摘要和互斥校验，不解析 ELF、不选择 EFI 入口；实际镜像 machine、格式、符号和装载约束由设备本地与 axloader 交接链决定。观察到同代次其他启动 ID 时，服务端最多删除旧事务并重试创建一次。`POST /api/v1/boot/jobs/{id}/start` 和 `PUT /api/v1/ota/image` 被接受返回 `202`；`202` 只表示准备交接或升级暂存，不表示内核已运行。`POST /api/v1/ota/confirm` 成功返回 `200`，代次、来源或升级 ID 不匹配返回 `409`。

设备明确返回 `400`、`413` 或 `422` 时，服务端读取受限响应体并解码顶层 `{code,message}`，发布 session loader `failed`、令串口状态进入 `Failed`，随后沿现有释放流程结束。原始错误消息保留在服务端，用户 API 和串口 WebSocket 返回安全错误提示。设备 `failed` 状态和首个错误可查询，后续同一 boot ID 的迟到更新不会清除该错误。`start` 发出后网络中断、超时、`409` 或 `5xx` 时只查询相同 `boot_epoch + boot_id`：`failed` 重放首个 code/message；仅当设备仍回报 `ready` 才可重发同 ID start 一次；其他情况显示交接结果未确认并保留当前串口 lease/console observation，直到串口关闭、session timeout 或显式取消。同一 boot generation 的后续 announcement 不会重新 create/upload/start；只有显式电源新测试或新 boot command 清除观察。服务器不会自动 DELETE、重建任务、更换 boot ID 或跨代启动。无法解码的设备错误体报告 `invalid_device_response`，保留 HTTP 状态和受限原文；读取失败或超过上限的响应会明确标记，截断 JSON 不会被当作完整错误。

装载器镜像库和指派任务使用下列 ostool-server 接口：

| 方法与路径 | 成功结果 | 主要冲突或校验错误 |
| --- | --- | --- |
| `GET /api/v1/admin/loader-images` | `200`，返回持久镜像元数据列表 | 镜像库读取失败返回 `500` |
| `POST /api/v1/admin/loader-images` | `201`，按请求体保存不透明镜像字节并返回 SHA-256、长度和可选 `X-Image-Version` | 空请求体、缺少/错误/不匹配的 `Content-Length` 或无效版本返回 `400`，超过 32 MiB 返回 `413`；不解析 PE/COFF 或 `Machine` |
| `DELETE /api/v1/admin/loader-images/{sha256}` | `204`，删除数据库中未被活动任务引用的镜像字节和元数据 | 摘要无效返回 `400`，镜像不存在返回 `404`，仍被非终态任务引用返回 `409` |
| `GET /api/v1/admin/boards/{board_id}/loader-updates` | `200`，返回该板卡当前任务或 `null` | 未知板卡返回 `404` |
| `POST /api/v1/admin/boards/{board_id}/loader-updates` | `201`，为 HTTP Boot 板卡创建绑定当前 MAC 的独立升级 ID；离线可先排队，不限制 CPU 架构 | 启动类型不支持、缺少 MAC 或身份冲突、板卡租约非空闲/已有 Session、已有非终态任务、设备有未确认升级或镜像已激活时返回 `409` |
| `DELETE /api/v1/admin/boards/{board_id}/loader-updates/{update_id}` | `200`，取消任意非终态任务并返回 `cancelled` 任务 | ID 已被替代或任务已经终结返回 `409` |

OTA 镜像对服务端是不透明的字节对象。`OtaStore` 接受非空且不超过 `MAX_IMAGE_BYTES`（32 MiB）的内容，保存标签、长度和 SHA-256，并在下发前验证文件完整性。axloader 独占 PE/COFF 格式、`Machine`、EFI Subsystem、平台加载限制及 A/B 试运行判断；server 和 Web UI 不用 CPU 架构判定 OTA 资格。旧 `GET /api/v1/loader-updates/{update_id}/image` 和 `POST /api/v1/loaders/ota-status` 已删除；现行链路由 server 反向调用设备 OTA 接口并从 `/status` 收敛 trial/confirm/rollback。

v7 的 `device::push_ota_image()` 复用设备 `PUT /api/v1/ota/image`，携带 `X-Axloader-Protocol-Version: 7`、`X-Boot-Epoch`、`X-Image-Sha256`、`X-Update-Id`、`X-Update-Source: server` 和准确的 `Content-Length`。服务端读取受限响应体，优先解码顶层 `{code,message}`；原始错误保留在服务端，`Job.error` 的管理 API/SSE 投影使用安全错误提示。设备响应的处理规则为：

| 设备结果 | 服务端行为 |
| --- | --- |
| `202 Accepted` | 镜像已校验并暂存，任务进入 `staged`；不表示最终升级成功 |
| `400 Bad Request` | 请求头或参数等请求错误，本次任务直接 `failed`，不重传相同镜像 |
| `413 Payload Too Large` | 超出设备限额，本次任务直接 `failed`，不重传相同镜像 |
| `422 Unprocessable Content` | 摘要、格式、`Machine` 或平台兼容性等确定性拒绝，本次任务直接 `failed`，不重传相同镜像 |
| `409 Conflict` | 刷新实际设备状态/启动代次，至少等待重试间隔后按状态决定是否再发；不消耗传输失败重试次数 |
| `503 Service Unavailable` | 保留等待/不可用原因，直到 OTA 状态、能力或启动代次变化才重新尝试，不持续重复 PUT |
| 网络中断、超时及其他 `5xx` | 持久记录错误并有限退避，最多三次投递失败；结果不确定时先核对设备状态和升级 ID，最后一次也先核对再判定失败 |

确定性拒绝至少保留 HTTP 状态、错误 code/message 及受限响应原文；读取拒绝响应体失败时保留 HTTP 状态和读取错误，仍不重传。升级 ID 匹配本任务的已暂存镜像不会再次下发；进入试运行后，仍要求来源为 `server` 且运行摘要匹配才能确认。缺失实际 `ota` 状态时任务等待并显示原因，不盲目发送，也不永久判为格式或架构错误。镜像格式和兼容性由接收它的 axloader 校验，并经后续 `/status` 收敛。

OTA 镜像和任务独立于 Session 持久保存，服务端重启后继续使用原升级 ID。空闲检查只限制新镜像下发；若设备已运行本任务对应、来源为 `server` 且运行摘要匹配的新槽，即使板卡已经进入活动 Session，服务端也会先确认该槽。只有设备实际运行新槽、持久确认且激活摘要匹配后，任务才进入 `succeeded`。重复或旧代次上报不能改写终态，也不能覆盖最初的终态失败原因。取消非终态任务不会远程改写设备状态，已进入待试槽的设备在未获确认时按自身 A/B 规则回滚。非终态任务引用的镜像不能删除；删除终态任务曾引用的镜像只回收数据库中的镜像字节和元数据，任务中保存的摘要、版本和长度仍可用于审计。

`Job` 在原有 `phase`、`error` 和 `delivery_attempts` 之外提供以下调度字段，随任务查询及 `ota` SSE 资源返回。客户端兼容旧服务器时应允许字段缺失；旧持久任务缺失字段时也按下列默认值恢复。

| JSON 字段 | 类型与默认值 | 含义 |
| --- | --- | --- |
| `next_delivery_at` | UTC 时间戳字符串或 `null`，默认 `null` | 下次允许投递的最早时间；到期后仍须核对设备状态和任务资格 |
| `waiting_for_device_change` | 布尔值，默认 `false` | 当前因设备不可用而等待 OTA 状态、能力或启动代次变化；不能靠时间到期持续重发 |

等待原因通过已有 `error` 展示。这些字段控制重试调度，不改变终态、取消或试运行确认条件。

### 查询开发板类型

```http
GET /api/v1/board-types
```

用于 `ostool board ls`。客户端只接受 `ostool-server` 的已聚合开发板类型列表：

```json
[
  {
    "board_type": "rk3568",
    "tags": [],
    "total": 2,
    "available": 1
  }
]
```

每个 `board_type` 仅有一个聚合条目。`total` 是该类型未禁用的开发板数量，`tags` 是这些开发板的标签并集。`available` 只统计当前可分配的板，排除资源占用、电源操作未完成、预置 DTB 已禁用和会话记录待补写等情况。创建会话成功后返回实际分配的 `board_id`。

### 创建会话

```http
POST /api/v1/sessions
Content-Type: application/json

{
  "board_type": "rk3568",
  "board_id": "rk3568-02",
  "required_tags": [],
  "client_name": "ostool"
}
```

用于 `ostool board connect` 和 `ostool board run`。`board_type` 必填，`board_id` 可选，`required_tags` 由当前 CLI 固定发送空数组，`client_name` 固定为 `ostool`。未提供 `board_id` 时，服务端在满足类型和标签条件的空闲开发板中自动分配；提供时只分配该 ID 对应的、类型匹配、未禁用且空闲的开发板。CLI 通过 `ostool board connect -b <BOARD_TYPE> --board-id <BOARD_ID>` 使用此能力；`--board-type` 仍是必填参数。

服务端会对 `board_id` 做首尾空白清理，清理后为空的值返回 `400`。不存在的开发板返回 `404`，开发板类型不匹配返回 `400`，指定开发板不可用时返回 `409`。客户端会将 CLI 参数规范化后发送，并在创建成功后校验响应中的 `board_id`；如果服务端返回了另一块开发板，客户端会尽力使用 `DELETE /api/v1/sessions/{session_id}` 释放刚创建的会话，然后报错，不会静默连接错误设备。

成功时返回 `201 Created`：

```json
{
  "session_id": "...",
  "board_id": "rk3568-01",
  "lease_expires_at": "2026-07-20T02:00:10Z",
  "serial_available": true,
  "boot_mode": "uboot",
  "ws_url": "api/v1/sessions/.../serial/ws"
}
```

`ws_url` 在非 axloader 模式且没有串口配置时为 `null`。axloader 的 `serial: null` 仍提供 WebSocket，先建立接收通道再上电和自动绑定。为兼容包含路径前缀的 Base URL，认证后端应返回不以 `/` 开头的 Base URL 相对路径，或者返回包含完整路径前缀的同源绝对 `ws://`/`wss://` URL。以 `/` 开头的值是 origin-relative URL，只适用于 API 确实部署在域名根目录的情况。

`boot_mode` 可为 `uboot`、`pxe` 或 `httpboot`。

当前 `ostool-server` 的会话 TTL 为 10 秒，CLI 建立会话后每秒发送一次心跳。本地会话及管理员会话按心跳续租；公网普通用户的到期时间取“当前时间加 10 秒”和正式租赁结束时间的较早者，不能用心跳延长正式租赁。

指定类型不存在时返回 `404`。可选的 `wait_timeout_ms` 指定等待资源的毫秒数，CLI 默认等待 60 秒。若所有符合条件的板都在等待历史补写，服务端会在同一期限内等待，补写完成后重新核对候选设备和授权。等待超时返回 `408` 和 `wait_timeout`。省略或传入 `0` 时不排队，资源忙返回 `409`，仅因待补写而无法分配时返回 `503`。

`board_id` 是向后兼容的可选 JSON 字段。旧客户端不发送该字段，仍按类型自动分配。新客户端连接会忽略未知 JSON 字段但仍按类型分配的旧服务端时，会通过成功响应中的 `board_id` 检测到服务端未执行指定分配，尽力释放该会话并报错；因此不会因为旧服务端静默忽略字段而连接到另一块真实设备。若旧服务端拒绝未知字段，则直接返回其错误。

### 查询会话详情

```http
GET /api/v1/sessions/{session_id}
```

请求没有请求体，成功返回 `200 OK`：

```json
{
  "session": {
    "id": "...",
    "board_id": "rk3568-01",
    "client_name": "ostool",
    "created_at": "2026-07-20T02:00:00Z",
    "last_heartbeat_at": "2026-07-20T02:00:01Z",
    "expires_at": "2026-07-20T02:00:11Z",
    "serial_connected": false,
    "state": "active"
  },
  "board": {
    "id": "rk3568-01",
    "board_type": "rk3568",
    "tags": ["lab"],
    "disabled": false
  },
  "serial_available": false,
  "serial_connected": false,
  "files": []
}
```

`session.state` 为会话生命周期状态。`board` 始终为设备摘要，不包含电源命令、串口设备路径、内部备注和完整启动配置；特权配置仅由管理 API 返回。`files` 的元素使用下方“上传会话文件”中的文件响应格式。

### 会话保活与释放

```http
POST /api/v1/sessions/{session_id}/heartbeat
DELETE /api/v1/sessions/{session_id}
```

两个请求均没有请求体。心跳成功返回 `200 OK`；会话正在释放时返回 `409 Conflict`：

```json
{
  "session_id": "...",
  "lease_expires_at": "2026-07-20T02:00:12Z"
}
```

删除成功时服务端返回 `202 Accepted` 且没有响应体；这只表示服务端已经接受异步释放请求。
服务端会等待会话任务退出、关闭开发板电源并清理会话文件，全部完成后才删除会话并把开发板
恢复为 `idle`。若释放步骤因串口或继电器短暂不可用而失败，会话会保持 `releasing`，
开发板 runtime 保留对应的 `active_session_id` 和 `last_release_error`，服务端每 5 秒重试
尚未完成的步骤；重试成功前该开发板不会重新分配。删除不存在的会话时返回 `404`，客户端也
将其视为已释放。

### 获取启动配置

```http
GET /api/v1/sessions/{session_id}/boot-profile
```

请求没有请求体，成功返回 `200 OK`。`boot.kind` 决定 `boot` 对象的具体字段：

```json
{
  "boot": {
    "kind": "uboot",
    "use_tftp": true,
    "dtb_name": "board.dtb",
    "kernel_load_addr": "0x80200000",
    "fit_load_addr": "0x82200000",
    "bootm_addr": "0x82200000",
    "network_mode": "dhcp",
    "board_ip": null,
    "server_ip": null,
    "netmask": null,
    "gatewayip": null
  },
  "server_ip": "192.168.1.2",
  "netmask": "255.255.255.0",
  "interface": "eth0",
  "http_base_url": "http://192.168.1.2:2999/"
}
```

`boot.kind` 可为 `uboot`、`pxe` 或 `httpboot`。`pxe` 的对象仅含可选 `notes`；`httpboot` 的对象只含可选 `serial_parameters`，不接受 `uefi_http` 或 `boot_arch`。HTTP Boot 的 MAC 位于顶层 `network_identity.mac_address`，不属于 boot profile。顶层 `server_ip`、`netmask`、`interface`、`http_base_url` 均可为 `null`。两种模式的设备网参数均为 `null`，公网 HTTP URL 使用配置的 HTTPS 来源，本地 URL 使用配置的 HTTP 服务地址，实际设备编排由服务端完成。

### 获取串口状态

```http
GET /api/v1/sessions/{session_id}/serial
```

请求没有请求体，成功返回 `200 OK`：

```json
{
  "available": true,
  "connected": false,
  "port": "/dev/ttyUSB0",
  "baud_rate": 115200,
  "ws_url": "api/v1/sessions/.../serial/ws"
}
```

非 axloader 模式没有串口时，`available` 和 `connected` 为 `false`，`port`、`baud_rate`、`ws_url` 均为 `null`。axloader 连接后 `connected` 只表示 WebSocket；新增 `runtime` 包含 phase、port、parameters、warning、error；内部 boot_epoch、binding_id 不序列化，`manager` 包含 pending、candidates、leased。`warning` 用于固件参数回退等非致命诊断，`error` 表示当前失败。首次绑定且尚未持有租约时，实际绑定前 `port`/`baud_rate` 为空；若 `Recovering` 仅表示仍在验证一个保留的实时租约，后台 `runtime.port` 继续反映该租约，但绑定标识不返回浏览器。配置了串口但服务端无法把稳定标识解析为当前设备路径时返回 `503 Service Unavailable`。

### 获取 TFTP 状态

```http
GET /api/v1/sessions/{session_id}/tftp
```

请求没有请求体，成功返回 `200 OK`：

```json
{
  "available": true,
  "provider": "builtin",
  "server_ip": "192.168.1.2",
  "netmask": "255.255.255.0",
  "writable": true,
  "files": [
    {
      "filename": "Image",
      "relative_path": "ostool/sessions/.../boot/Image",
      "tftp_url": "tftp://192.168.1.2/ostool/sessions/.../boot/Image",
      "http_url": "http://192.168.1.2:2999/share/sessions/.../boot/Image",
      "size": 1048576,
      "uploaded_at": "2026-07-20T02:00:00Z"
    }
  ]
}
```

`provider` 可为 `builtin` 或 `system_tftpd_hpa`。`server_ip`、`netmask` 以及每个文件的 `tftp_url` 和 `http_url` 可为 `null`。`available` 表示 TFTP 已启用、健康、可写且能解析服务端 IP。文件响应中的 `relative_path` 是相对于 TFTP 根目录的存储路径，包含 `ostool/sessions/{session_id}/`；它不是上传时 `X-File-Path` 使用的会话内相对路径。

### 获取和下载预置 DTB

```http
GET /api/v1/sessions/{session_id}/dtb
GET /api/v1/sessions/{session_id}/dtb/download
```

第一个请求没有请求体，成功返回 `200 OK` 的 DTB 元数据：

```json
{
  "dtb_name": "board.dtb",
  "relative_path": "ostool/sessions/.../boot/dtb/board.dtb",
  "session_file_path": "boot/dtb/board.dtb",
  "tftp_url": "tftp://192.168.1.2/ostool/sessions/.../boot/dtb/board.dtb"
}
```

`relative_path` 是相对于 TFTP 根目录的完整存储路径，`session_file_path` 才是会话内路径。没有预置 DTB 时上述四个字段均为 `null`。下载接口没有请求体，成功返回 `200 OK`、`Content-Type: application/octet-stream` 和 DTB 原始字节；未配置预置 DTB 或文件不存在时返回 `404`。

### 开关机

```http
POST /api/v1/sessions/{session_id}/board/power-on
POST /api/v1/sessions/{session_id}/board/power-off
```

这两个端点接受可选 JSON 请求体：

```json
{ "request_id": "client-generated-unique-id" }
```

`request_id` 长度为 1–128 字节。按键模式必须提供（缺少返回 `400`）；同一 ID 和相同动作重放不再按键，同一 ID 改变动作返回 `409`。去重仅限服务器当前进程，进程重启后不能自动重发未知动作。`switch` 模式保留无请求体调用；CLI 现有调用在内部为一次动作生成一次 UUID。没有新增重启端点或命令。

按键失败时，如果释放未确认，返回 `500 power_button_release_unconfirmed`；如果已确认释放但动作失败，返回 `500 power_button_failed`。这两种响应都提示核对板卡状态，底层串口错误仅写入服务器日志。

成功返回 `200 OK`：

```json
{
  "ok": true,
  "message": "..."
}
```

`message` 由具体电源管理实现返回；按键模式为“按键动作完成”，实际电源仍为 `unknown`，不表示已开机或已断电。

### 上传会话文件

板卡配置了预置 DTB 时，当前会话的 `boot/dtb/<dtb_name>` 路径从会话创建起只读，即使尚未下载或生成该文件也受保护。通用上传、HTTP Boot 文件或内核上传以及删除请求若指向该路径，服务返回 `403 Forbidden`。同一目录下的其他文件仍可写入和删除。

```http
PUT /api/v1/sessions/{session_id}/files
X-File-Path: <relative_path>

<raw file bytes>
```

`X-File-Path` 必填，必须是相对于会话根目录的文件路径；绝对路径、`.`/`..` 段以及以 `/` 结尾的路径会被拒绝。请求体是文件原始字节，再次上传到同一可写路径会覆盖原文件。请求体大小受服务器配置 `upload_limits.session_file_max_mib` 限制，超限返回 `413 Payload Too Large`。成功返回 `201 Created`：

```json
{
  "filename": "Image",
  "relative_path": "ostool/sessions/.../boot/Image",
  "tftp_url": "tftp://192.168.1.2/ostool/sessions/.../boot/Image",
  "http_url": "http://192.168.1.2:2999/share/sessions/.../boot/Image",
  "size": 1048576,
  "uploaded_at": "2026-07-20T02:00:00Z"
}
```

响应中的 `relative_path` 是包含 `ostool/sessions/{session_id}/` 的 TFTP 根目录相对路径；上传和后续查询、删除时仍使用会话内路径 `boot/Image`。`tftp_url` 和 `http_url` 均可为 `null`；能够解析板端可访问的服务地址时，`http_url` 使用该地址。会话文件 HTTP 共享不依赖 TFTP 是否启用。

### 列出、查询和删除会话文件

```http
GET /api/v1/sessions/{session_id}/files
GET /api/v1/sessions/{session_id}/files/{path}
DELETE /api/v1/sessions/{session_id}/files/{path}
```

三个请求均没有请求体。前两个请求成功返回 `200 OK`：列表接口返回文件对象数组，单文件接口返回一个文件对象，格式与上传会话文件的成功响应相同。删除成功返回 `204 No Content`，文件不存在时删除同样按成功处理。URL 中的 `path` 必须是会话内相对路径，不应使用响应里的完整 `relative_path`。

`/api/v1/sessions/{session_id}/files/{path}` 只支持读取和删除，使用 `PUT` 返回 `405 Method Not Allowed`。上传请使用 `PUT /api/v1/sessions/{session_id}/files` 并指定 `X-File-Path` 请求头。

### 下载共享会话文件

```http
GET /share/sessions/{session_id}/{relative_path}
Range: bytes=<start>-<end>  # 可选
```

该端点适用于所有 boot mode，与 TFTP 和 HTTP Boot 开关无关。无 Range 时返回 `200 OK` 和完整文件；合法单段 Range 返回 `206 Partial Content`。与 HTTP Boot 下载相同，当前实现会忽略不合法或不支持的 Range 并返回完整的 `200 OK` 响应，而不是返回 `416`。响应的 `Content-Type` 根据文件名推断。URL 仅在 session 活动期间有效，session 释放、超时或进入 releasing 状态后返回 `404`，对应文件随 session 清理。

### 上传 HTTP Boot 文件

```http
PUT /api/v1/sessions/{session_id}/http-boot/files
X-Axloader-Protocol-Version: 7
X-File-Path: <relative_path>

<raw file bytes>
```

`X-Axloader-Protocol-Version` 必须为 `7`，并在解析请求体、检查 session 或写文件前校验；缺失、非法或不等值返回顶层 `{"code":"unsupported_protocol","message":"axloader protocol 7 is required"}` 和 `400`，且无文件副作用。`X-File-Path` 必填并遵循会话文件上传的相对路径规则，请求体是文件原始字节。该接口仅接受 `boot.kind = "httpboot"` 的活动会话，并要求服务端启用 HTTP Boot；其他 boot mode 返回 `400 Bad Request`，HTTP Boot 被禁用时返回 `409 Conflict`。请求体大小受服务器配置 `upload_limits.session_file_max_mib` 限制，超限返回 `413 Payload Too Large`。成功返回 `201 Created`：

```json
{
  "filename": "kernel.elf",
  "relative_path": "ostool/sessions/.../kernel.elf",
  "http_url": "https://board.example.com/boot/sessions/.../kernel.elf",
  "size": 1048576,
  "uploaded_at": "2026-07-20T02:00:00Z"
}
```

响应中的 `relative_path` 同样是包含 `ostool/sessions/{session_id}/` 的存储路径，而不是后续下载 URL 使用的会话内路径。

### 下载 HTTP Boot 文件

```http
GET /boot/sessions/{session_id}/{path}
Range: bytes=<start>-<end>  # 可选
```

该接口供目标机 HTTP Boot 下载已上传文件，请求没有消息体，仅适用于 `boot.kind = "httpboot"` 的活动会话且要求服务端启用 HTTP Boot；其他 boot mode 返回 `400 Bad Request`，HTTP Boot 被禁用时返回 `404 Not Found`。无 Range 时成功返回 `200 OK` 和文件原始字节；带合法单段 Range 时返回 `206 Partial Content`，并包含 `Content-Range`、`Content-Length`、`Accept-Ranges: bytes`。当前实现对不合法或不支持的 Range 不返回 `416`，而是忽略 Range 并返回完整的 `200 OK` 响应。响应的 `Content-Type` 根据文件名推断。`path` 必须是会话内相对路径。会话进入 `releasing` 时返回 `409 Conflict`，会话被移除后返回 `404 Not Found`。

### 上传 HTTP Boot 内核

```http
PUT /api/v1/sessions/{session_id}/http-boot/kernel
X-Axloader-Protocol-Version: 7
X-HttpBoot-Remote-Name: <remote_name>        # 可选，默认 kernel.elf
X-HttpBoot-Initramfs-Path: <relative_path>   # 可选，当前 Session 已上传的宿主归档路径
X-HttpBoot-Dtb-Path: <relative_path>         # 可选，当前 Session 已上传的 DTB 路径
X-HttpBoot-Cmdline: <cmdline>                 # 可选，宿主内核命令行

<raw kernel bytes>
```

该接口与普通 HTTP Boot 文件上传具有相同的 v7 门禁、会话类型和服务开关限制。`X-HttpBoot-Remote-Name`、`X-HttpBoot-Initramfs-Path` 和 `X-HttpBoot-Dtb-Path` 都必须是合法的会话内相对路径。若配置归档或覆盖 DTB，先通过 `PUT /http-boot/files` 上传到**同一 Session**，再发布内核；服务端拒绝不存在、为空或超过限额的文件（initramfs 上限 256 MiB，HTTP Boot DTB 上限 2 MiB，与管理端 DTB 存储上限 10 MiB 分开计算），读取后记录大小与 SHA-256。未提供 `X-HttpBoot-Dtb-Path` 时，若板卡配置了预置 `boot.dtb_name`，服务端从 DTB 存储读取预设并按同样的 2 MiB 上限校验。发布时保存所选 DTB 的快照，重试时使用同一份内容。两者皆无则不发送 `dtb`。`X-HttpBoot-Cmdline` 最长 4095 字节，只允许可打印 ASCII 和空格，超限或含控制字符返回 `400`。请求体是待传输的实际文件字节；server 不解析 ELF、不检查 ISA/image format，也不选择 EFI 入口。设备启动时由 axloader 根据本机 target 校验真实镜像并拒绝不兼容文件。内核大小受服务器配置 `upload_limits.session_file_max_mib` 限制，超限返回 `413 Payload Too Large`。成功返回 `201 Created`：

```json
{
  "boot_id": "...",
  "kernel_url": "https://board.example.com/boot/sessions/.../kernel.elf",
  "kernel_size": 1048576,
  "kernel_sha256": "..."
}
```

上传先校验本次请求体，再写入内核文件并计算长度/SHA-256。同一 Session 的内核写入、启动命令发布与设备交接互斥，后续上传等待当前操作完成，避免读取并发覆盖的文件。等待结束后若 Session 已停止或进入释放流程，请求返回 `409`；会话已移除时返回 `404`。设备交接在等待互斥锁和执行期间均可因电源代次变化或会话停止而取消。

响应模型允许 `kernel_sha256` 为 `null`，但当前 `ostool-server` 会计算并返回 64 位小写十六进制 SHA-256。`ostool board run` 固定发送 v7 Header；默认上传 ELF 并使用 `remote_name=kernel.elf`，开启 `http_boot_image = true` 或指定 `http_boot_image_file` 时发送校验过头部的 ARM64 `Image` 并使用 `remote_name=Image`。配置 `initramfs` 时先以同一 v7 Header 上传为 `initramfs.cpio` 并设置 `X-HttpBoot-Initramfs-Path: initramfs.cpio`。DTB 按 `dtb_file`（含可选 `dtb_overlays`）> 无 `dtb_file` 但有 `dtb_overlays`（通过 `GET /dtb` 与 `GET /dtb/download` 拉取板卡预置树并叠加）> 服务端预置 `boot.dtb_name` 生效；前两种情况先上传为 `board.dtb` 并设置 `X-HttpBoot-Dtb-Path: board.dtb`。device job 仅携带长度、摘要及可选 cmdline/initramfs/dtb（无 `dtb` 时省略字段），不再携带 arch、image format 或 entry symbol。设备尚未上线时可以先完成上传。服务器在串口交接前再次读取内核和归档并核对长度与摘要，并确认 `boot_capabilities.dtb == true`（仅当清单包含 `dtb` 时）；实际 ELF 解析、本机 machine/EFI 入口和装载范围由 axloader 在 `start` 时一次完成。设备明确拒绝后，错误 code/message 会发布到 session loader/WebSocket，保留首个失败状态，后续 broadcast 不会重复上传或启动。

## 串口 WebSocket API

会话创建或串口状态响应中的 `ws_url` 用于建立串口连接。客户端先将 HTTP/HTTPS Base URL 的 scheme 分别转换为 `ws`/`wss`，再按标准 URL 规则解析 `ws_url`：

- `ws://` 或 `wss://` 绝对 URL 直接使用；认证模式下必须使用对应的 WebSocket scheme，并与 Base URL 使用相同的 host 和有效端口；
- 不以 `/` 开头的相对路径追加到 Base URL 路径，这是支持带路径前缀部署时应使用的格式；
- 以 `/` 开头的路径从当前 origin 根目录解析并丢弃 Base URL 路径前缀，只能在 API 部署于域名根目录时使用。

例如 Base URL 为 `https://www.iamhack.com/webapp/ostoolmanagephp/`，服务端返回 `"api/v1/sessions/.../serial/ws"` 时，客户端连接 `wss://www.iamhack.com/webapp/ostoolmanagephp/api/v1/sessions/.../serial/ws`。

当前 `ostool-server` 的响应代码生成 `/api/v1/sessions/.../serial/ws`。这个值只在服务位于 origin 根目录时能保持正确；如果认证后端或反向代理把 API 挂载到路径前缀下，不能原样透传它，必须改为 Base URL 相对路径或带完整前缀的同源绝对 URL。

```http
GET /api/v1/sessions/{session_id}/serial/ws
Upgrade: websocket
Authorization: Bearer <access_token>  # 仅 required 模式
```

握手时会话不存在返回 `404 Not Found`；非 axloader 板卡没有串口、会话正在释放或已有串口 WebSocket 连接时返回 `409 Conflict`。每个会话同时只允许一个串口连接。

WebSocket 连接成功后发送 `opened` 控制消息并自动执行开发板上电。U-Boot 先打开手动串口；axloader 先建立接收通道，网络就绪后自动发现并移交串口租约，再以绑定令牌确认和启动。等待时继续处理 Ping、Close 和心跳。服务端将串口输出作为二进制帧发送，客户端也可直接通过二进制帧写入原始串口字节。

服务端文本控制消息如下：

```json
{"type":"opened"}
```

```json
{"type":"closed"}
```

```json
{"type":"error","message":"automatic power-on failed: ..."}
```

客户端还可以使用 `tx` 文本消息写入 UTF-8 或 Base64 编码的数据；省略 `encoding` 时按 `utf8` 处理：

```json
{"type":"tx","encoding":"utf8","data":"help\n"}
```

```json
{"type":"tx","encoding":"base64","data":"AAE="}
```

客户端主动结束串口会话时发送：

```json
{"type":"close"}
```

收到客户端 `close`、WebSocket Close 帧、会话释放信号或串口连接结束后，服务端关闭串口并请求释放会话；会话释放流程负责关闭开发板电源。若串口状态已为 `Failed`，关闭和后续状态更新会保留该状态及最初的错误原因，服务端在关闭 WebSocket 前通过 `error.message` 发送该原因。客户端发送 Ping 时服务端回复相同 payload 的 Pong。无法解析的文本消息、缺少 `tx.data` 或不支持的 `encoding` 会终止串口处理。

收到标准 WebSocket Close 帧后，服务端发出底层已排队的关闭确认，保留对端的关闭码和原因，不再追加文本消息。服务端主动正常结束时先发送 `closed` 文本事件，再使用关闭码 `1000`；串口打开或运行失败时先发送 `error`、`closed`，再使用关闭码 `1011`。关闭握手最多等待 1 秒，超时或对端直接断开后仍继续清理串口和释放会话。

## REST API 错误响应

Board REST 和 Management API 业务处理器产生的错误使用以下格式：

```json
{
  "code": "not_found",
  "message": "board type `rk3568` not found",
  "details": null
}
```

`details` 是预留 JSON 字段，当前 `ostool-server` 的 `ApiError` 固定返回 `null`。常见 `code` 包括 `bad_request`、`payload_too_large`、`not_found`、`conflict`、`service_unavailable` 和 `internal_server_error`。请求在进入业务处理器前由 Axum 拒绝时不保证使用此结构，例如无法反序列化 JSON 请求体时可能直接返回 `422 Unprocessable Entity`；WebSocket Upgrade 提取失败时也使用框架自身的错误响应。

`ostool` 客户端只使用 Board REST API 错误中的 `code` 和 `message`。任一 Board REST 请求返回 `401 Unauthorized` 时，客户端保留原错误，不自动刷新或重放该业务请求；仅清理被拒绝且仍匹配当前保存记录的凭据，不删除另一个命令保存的新登录，也不清除独立于环境变量 token 的保存记录。WebSocket 握手返回 `401` 时当前不会触发该凭据清理逻辑。公网版 Management API 会生成认证与权限错误；既有网关和反向代理的认证错误不一定使用上述 JSON 格式，CLI 保留状态码并兼容纯文本错误。

## ostool-server 实时管理接口

`PATCH /api/v1/admin/users/{id}` 接收 `{"disabled": boolean}`，需要 `users.manage`，
成功返回 `204`。只更新禁用标志，不改动用户名、邮箱、角色、名称或密码，
沿用目标权限、自禁用及最后管理员保护；状态变化会撤销该用户现有凭据。
两个状态 PATCH 均拒绝未知字段，并通过现有 SSE 通知列表更新。
角色快捷启用/禁用沿用带 `revision` 的 `PUT /api/v1/admin/roles/{id}`，
内置角色和当前账号使用的角色仍不能变更状态。

管理端新增 `GET /api/v1/admin/events`（SSE）、
`POST /api/v1/admin/power-actions` 和
`GET /api/v1/admin/power-actions/{id}`。快照、重放、错误恢复以及电源请求
幂等语义见 [管理界面与事件协议](admin-ui.md)。现有 CLI/loader REST 和串口
WebSocket 契约保持不变。

### 页面查询与事件通知

管理、个人、站点和账号安全事件流使用统一的 `snapshot` 和 `update` 信封。
`data` 只携带已获授权的实时资源，普通资源由 REST 返回。服务端拒绝未定义的订阅参数，返回 400。
可选的 `invalidated` 数组表示需要重新读取的资源，空更新仍会推进游标。
例如管理端订阅 `GET /api/v1/admin/events?topics=dtbs,runtimes` 后可能收到

```json
{"epoch":"demo","revision":12,"kind":"update","data":{"runtimes":{}},"invalidated":["dtbs"]}
```

- `GET /api/v1/admin/live?topics=runtimes,sessions` 按主题返回当前实时快照。支持的主题见[管理界面](admin-ui.md)。
  指定空主题或非实时资源返回 400。公网版按每个主题校验权限，缺少任一权限返回 403。快照在 5 秒内未就绪返回 503。
- `jobs`、`virtual.devices`、`power_actions` 和 `ota.jobs` 的列表项提供 `created_at`。
  虚拟设备记录当前实例的创建时间。没有记录创建时间的历史 OTA 任务和电源恢复记录返回 `null`。
- `GET /api/v1/site/device-documents` 公开返回按设备 ID 索引的文档摘要，包含标题、摘要、图片地址、版本和最近更新时间 `updated_at`。
  正文单独通过 `GET /api/v1/site/device-documents/{id}` 读取。
- `GET /api/v1/admin/rentals/editor` 需要 `rentals.manage`，可传 `id`、`user`、`q`、`board`、`from`、`to`。
  响应包含 `query`、`users`、`more_users`、`rental` 和 `bookings`。本地版返回 404。
- 用户、租赁、申请页面保留 `list_view` 选择通知类别，管理端还需订阅 `listing`。
  审计与会话历史订阅 `audit` 和 `session_history`。分页、搜索和时间范围交给对应 GET，
  修改筛选条件无需重建 SSE。读取审计列表仍会写入审计记录，该读取本身不会触发下一次列表刷新。
- 单板编辑通过 `board_editor_id` 指定变更范围，收到 `board_editor` 时重新读取当前单板及其 `device-connection`。
  `include_site=1` 和 `include_security=1` 合并对应的变更通知，个人资料与安全数据始终通过授权 GET 读取。

### 分页与日历查询

后台 SSE 可携带 `topics=site,server,audit` 选择资源。初始快照可能只含已就绪的实时资源，
后续通过 `update` 补齐，客户端应保留尚未更新的集合。
`list_view=users|rentals|rental_requests` 选择列表变更通知，个人工作台仅支持后两种。

GET `/api/v1/admin/users`、`/api/v1/admin/rentals`、`/api/v1/admin/rental-requests`
按资源支持 `q`、`status`、`role`、`board`、`user`（用户 ID、用户名或邮箱）、`page`、`page_size`，
统一返回 `{active,query,items,total,page,page_size}`，默认 20 条，最多 100 条。
查询使用固定排序和同一数据库快照，越界页收敛到最后一页；总数为筛选后的总数。
`status` 对用户为 `true|false`（是否禁用），租赁为 `scheduled|active|expired|cancelled`，
申请为 `pending|approved|rejected|cancelled`；空值表示全部。

个人 GET `/api/v1/account` 返回 `profile`、`catalog`、`account_summary`、`personal_tokens`，
其中汇总字段为 `active`、`scheduled`、`pending`，不再附带全部租赁或申请。
GET `/api/v1/account/rentals`、`/api/v1/account/rental-requests`
使用相同分页结构，服务端额外固定当前用户 ID，传入其他用户筛选不能扩大数据范围。

后台租赁编辑通过 `rental_editor` 接收变更通知。编辑接口最多返回 50 个用户搜索结果，
当前选择的用户优先保留，查询范围最长 370 天。
GET `/api/v1/account/availability?board=...&from=...&to=...` 返回 `{query,items}`，
不包含其他用户姓名、邮箱和备注。每个日历范围最多 10000 条，超出时要求缩小范围。
审计筛选选项共享缓存 60 秒；日志行及分页总数仍实时查询。

## ostool-server 浏览器认证与账号安全

本节适用于公网版网页端，本地版不启用身份接口。上述 CLI Device Authorization、
`/oauth/token`、`/oauth/revoke`、Bearer/PAT 协议保持不变。公网版启用身份和租赁 API，
CLI 使用 `auth_mode=required`；业务数据和会话文件均由所选数据库存储。

浏览器认证使用 HttpOnly、SameSite=Strict 的独立前台/后台 Cookie，不返回访问/刷新令牌。
HTTPS Cookie 带 Secure 和 `__Host-` 前缀。网页请求同源并携带 Cookie，
后台共享身份接口使用 `X-Ostool-Surface: admin`；网站默认为 website。
SSE 使用同源 Cookie，可用 `surface=admin` 指定后台，禁止将令牌放在 URL 查询中。

1. `GET /api/v1/auth/config` 返回运行版本、是否允许注册、人机验证与邮件可用性。
2. `GET /api/v1/auth/captcha?action=login|admin_login|register|registration_email|password_reset`
   返回 `id`、`provider`、`expires_in`。默认 image 还返回 `image_data_url`（PNG）。
   Turnstile 返回 `site_key`/`action`；服务端校验 action/hostname，不能直接跳过。
3. `POST /api/v1/auth/login` 或 `POST /api/v1/admin/auth/login`：

   ```json
   {
     "email": "user@example.com",
     "password": "your-long-passphrase",
     "verification": {"captcha_id": "UUID", "captcha_code": "AB29Q"}
   }
   ```

   网页账号密码框自动移除所有空白字符，包括首尾和中间的空格。直接调用 API 时，含空白的密码会被拒绝。
   旧密码含空白的账号需要通过找回密码或管理员重置后再登录。

   本地图形验证码为自生成 PNG，120 秒后失效；Turnstile challenge 为 300 秒。每次提交消耗，绑定用途、来源 IP、User-Agent 和签发时的人机验证配置。
   Turnstile 将 token 放在 `captcha_code`，同时提交服务器给出的 `captcha_id`。
   challenge 响应增加 `cdata`（等于本次 UUID），前端渲染时传入 `cData`；服务端向 Cloudflare
   Siteverify 校验 token，要求 hostname 属于允许列表、action 一致、cdata 等于本次 challenge。
   空白或超长答案也消费 challenge；切换提供商、密钥或域名配置后须重新获取。
   Cloudflare 服务不可用返回 503；Secret Key 被拒绝时为 `captcha_configuration_invalid`，
   普通验证失败为 400 `captcha_invalid`，不会自动降级到本地验证码。
   登录成功返回 200 `{"authenticated":true,"enrollment_required":false}` 并设置 Cookie；
   需要双重验证时返回 202 `{"mfa_required":true,"challenge_id":"UUID","expires_in":300}`，
   此时尚未登录。提交
   `POST /api/v1/auth/mfa/verify {"challenge_id":"UUID","code":"动态码或恢复码"}`
   完成验证，最多五次尝试。

4. `POST /api/v1/auth/register` 在上述登录字段基础上可带 `display_name`，
   未要求邮箱验证时 CAPTCHA action 必须为 register。默认不需要邮件验证码。
   在后台开启注册邮箱验证后必须带
   `email_challenge_id` 和 `email_code`，发送邮件时已完成人机验证，最终注册不再要求第二次 CAPTCHA。
   注册成功 201，设置网站 Cookie。
   新建或修改的密码至少 8 个字符、最多 1024 字节，且不能包含空白字符；注册失败使用通用 400 提示。
5. `POST /api/v1/auth/refresh` 使用刷新 Cookie，轮换 Cookie；重复使用已轮换令牌撤销
   整个登录链。`POST /api/v1/auth/logout` 撤销当前客户端登录并清 Cookie。
   网站与后台退出相互独立。`GET /api/v1/auth/me` 返回当前用户与
   `mfa_enrollment_required`；后者为 true 时仅能完成管理员验证器设置。

| 接口 | 行为 |
| --- | --- |
| GET /api/v1/auth/security | 验证器启用状态、剩余恢复码数、邮箱状态与功能可用性 |
| GET /api/v1/auth/security/events | 当前用户安全状态变更通知，无管理或他人信息 |
| POST /api/v1/auth/step-up | `password`、可选 `code`；验证成功授权当前会话敏感操作 180 秒 |
| POST /api/v1/auth/security/enrollment | 生成临时 challenge_id、secret、qr_image，须确认才生效 |
| POST /api/v1/auth/security/confirm | `challenge_id`、`code`；绑定验证器，返回八个只展示一次的恢复码 |
| DELETE /api/v1/auth/security/mfa | 关闭验证器；强制验证策略下的管理员不可关闭 |
| POST /api/v1/auth/security/recovery-codes | 重新生成恢复码，旧码立即失效 |
| GET /api/v1/auth/security/sessions | 当前用户的登录设备，隐藏令牌和摘要 |
| DELETE /api/v1/auth/security/sessions/{id} | 撤销所属登录链；不能访问其他用户会话 |
| POST /api/v1/auth/security/sessions/others | 撤销其他登录链，保留当前会话 |

前台个人中心的安全设置、PAT 创建和设备码授权等敏感操作需要最近身份验证。
超时返回 403、`code=reauth_required`，前台客户端完成 step-up 后重试一次。
管理后台的变更、审计导出及账号安全管理使用当前管理员登录会话，不再要求密码或 MFA 二次验证；
该规则依据数据库中的管理员身份和后台会话类型判断，不能通过请求头切换来绕过前台验证。
MFA 设置变更会撤销其他会话/PAT，保留当前已验证会话。
会话默认绝对 30 天、请求空闲一天；刷新不延长绝对期限或 step-up 期限。

邮件服务是可选功能，支持自定义 SMTP、Brevo、Mailjet 和 Amazon SES。登录页始终显示“忘记密码？”；未配置发送服务或关闭密码找回时，找回页面说明不可用并提示联系管理员。邮件码与重置链接默认十分钟、五次尝试（含格式错误）、成功后一次消费。
以下邮件接口均使用 JSON：

- `POST /api/v1/auth/email-code`：`email`、`action=register|password_reset`、
  `verification`（对应 CAPTCHA action 为 registration_email 或 password_reset），返回
  `challenge_id`、`expires_in`、`resend_after` 和统一提示。
- `POST /api/v1/auth/registration-email/verify`：`email`、`challenge_id`、`code`，
  成功返回 `{"verified":true}`，仅校验，不创建账号、不消费验证码，也不重置错误次数。
  仅注册开放且启用注册邮箱验证时可用；每 IP 10 次/15 分钟，并与最终注册共用验证码尝试上限。
  错误、过期、已使用等情况返回 400 `registration_email_invalid`。
- `POST /api/v1/auth/password-reset`：`challenge_id`、`code`、`new_password`；其中 `code` 为邮件链接中的 43 字符随机凭据（256 位），不再是六位验证码。
  成功撤销原凭据，已启用的双重验证保留。
- `POST /api/v1/auth/security/email`：为当前账号发验证邮件；前台会话需要最近身份验证。
- `POST /api/v1/auth/security/email/confirm`：`challenge_id`、`code`，验证当前邮箱。

注册发送验证码时，已使用的邮箱（包括停用账号）返回 `409 registration_email_used`，不签发验证码、不记录邮件投递；检查仍经过人机验证和来源 IP 限流。找回密码继续对未知及停用账号返回统一受理响应。

注册界面按“填写邮箱 → 验证邮箱 → 设置账号”推进。第二步调用独立校验接口，第三步提交注册
时再次校验；账号创建与验证码消费在同一事务提交，用户名冲突、协议更新等失败可修改后重试。
允许返回上一步并保留账号草稿；修改邮箱/验证码清除已验证状态，过期退回验证步骤，重发需重新
完成人机验证。未要求邮箱验证时跳过验证步骤，最终注册继续检查 CAPTCHA。
找回密码发送一次性重置链接，用户点击邮件中的 `/password-reset#challenge_id=...&code=...` 后设置新密码。链接使用配置的站点地址生成，凭据只在 URL fragment 和页面内存中，打开后从地址栏移除；GET 页面不会消费凭据，只有成功提交密码才会消费。数据库仅保存凭据摘要，公开响应和邮件投递记录均不返回链接凭据。链接过期、作废或已使用时可重新申请邮件。注册和找回页面支持重复提交保护，并根据 `Retry-After` 更新倒计时，同一标签页刷新后保留邮件发送冷却。升级前发出的六位恢复验证码请重新申请为邮件链接。

邮件发送异步执行，受理响应不代表 SMTP 已接受。未知或禁用账号申请恢复码、SMTP 发送失败
使用相同受理响应；实际发送结果见后台投递记录，`sent` 仅表示 SMTP
已接受，不代表到达收件箱。发送有 15 秒总超时，进程中断不自动重试；可在冷却结束后重发。
默认在 CAPTCHA 校验前每 IP 限制 30 次邮件码请求/15 分钟；所有邮件用途共用每邮箱 60 秒冷却、
每邮箱 5 次/小时、每 IP 8 次/小时，以及全站 100 次/小时额度。共享邮箱/IP 额度和窗口来自
`email_policy`，注册额外受 `registration_email_policy` 约束，冷却取两者较大值。
未知账号和发送失败仍消耗额度，换用途不能绕过总额度。密码恢复确认、已登录邮箱确认各有
每 IP 10 次/15 分钟限制。持久限流写入失败时返回 503，验证码不明文入库或向公开接口返回；下述本地调试预览为后台显示例外。

超限统一返回 429、`code=rate_limited`、`Retry-After` 响应头；
Cookie 写请求拒绝不匹配/缺失的 Origin。配置、部署与升级说明见
[服务器安全文档](../README.md#security-configuration)。

本地测试可在后台系统设置开启 `settings.dev_registration_codes`（默认 false，API 必须回环监听），
仍使用 public 版并开启注册邮箱验证，无需重启。此时注册邮件模拟发送，无需 SMTP；人机验证、
邮箱/IP/全站额度、一次性消费等规则不变。密码恢复与当前邮箱验证不模拟。
调试注册码开关与 `admin_allowed_networks` 允许网段都是持久化账号策略字段；网段更新必须覆盖当前管理员来源，避免锁定后台。
后台 `mail-deliveries` 记录增加 `transport=smtp|development`；开关启用且注册码仍有效时，模拟注册
记录可带 `development_code={value,expires_at}`。读取权限仍为 `security.read`，REST 与后台 SSE 同步，
注册响应、公开配置及公开事件不包含注册码。预览仅保存在当前进程内存，数据库只保存摘要；
使用、替换、作废或过期后隐藏，重启后不可恢复预览。后台按到期时间本地隐藏验证码，不新增轮询。

## 站点配置与注册协议版本

公网认证入口的短期 IP 和人机验证流量在进程内限流。账号、双重验证、注册与邮件预算保存在当前数据库，服务重启后继续计数。
超限返回 429 并提供 `Retry-After`，持久窗口写入失败或无法分配新窗口时返回 503。

公开事件流 `GET /api/v1/site/events` 只通知 `site`、`device_catalog`、`device_documents` 的变更。

- `GET /api/v1/account/events` 和 `GET /api/v1/auth/security/events` 可加 `include_site=1`
  合并上述公开通知。管理流通过 `topics` 订阅 `site`。
- 公网版的 `GET /api/v1/account/events` 和 `GET /api/v1/admin/events` 可加 `include_security=1`，
  收到 `security` 通知后查询当前账号安全状态和登录设备。强制绑定双重验证期间使用专用安全流。
- 两个参数默认关闭。切换订阅范围时新建连接，不携带旧订阅的 `Last-Event-ID`。

管理页保存使用 PUT /api/v1/admin/site-settings，提交 revision 和完整 settings；
版本冲突返回 `409 site_revision_conflict`。协议正文与标题发布新版本，旧版本不可改写。

注册请求新增 legal 对象，其中 accepted 必须为 true，terms_version 和 privacy_version
必须匹配当前已发布版本；缺失同意时拒绝注册，版本变化返回 409 legal_changed。
注册与同意记录在同一事务完成，不会创建缺少对应同意记录的账号。
站点配置包括名称、简称、标语、描述、标志和图标路径、联系方式、备案信息、版权、
维护提示以及用户协议和隐私政策。设置保存到数据库，部署密钥与连接凭据不返回浏览器。

| 接口 | 行为 |
| --- | --- |
| `GET /api/v1/site` | 公开配置与协议版本 |
| `GET /api/v1/site/events` | 公开配置、设备目录和设备文档的 SSE，不含私人或后台数据 |
| `PUT /api/v1/admin/site-settings` | 管理员提交 `revision` 与完整 `settings`，需近期身份复核 |
| `GET /api/v1/admin/legal-history` | 每类文档最近 100 个协议发布版本 |
| `GET /api/v1/site/legal/{terms|privacy}/{version}` | 指定历史版本的 JSON |
| `GET /api/v1/admin/mail-deliveries` | 最近 100 次邮件投递，网页通过后台 SSE 更新 |

`site_settings` 保存配置修订，`legal_document_versions` 保存不可变协议版本，
`user_legal_acceptances` 保存逐用户同意记录。邮箱验证、密码重置与密码修改事件使用独立表，
验证码仅存摘要；成功、过期、超限或凭据版本变化后不可复用。完整字段和约束以
[初始迁移](../migrations/20261022000000_initial_schema.sql)为准，
配置和密钥管理见[服务器说明](../README.md#security-configuration)。

## 人机验证配置测试

后台支持本地图形验证码（`captcha_provider=image`，服务器自生成 PNG）与 Cloudflare Turnstile
（`captcha_provider=turnstile`）。Site Key、Secret Key 和允许域名在账号策略及 `secret_updates`
中保存；Secret Key 加密存储，只返回配置状态。域名列表支持空格、换行、中英文逗号，忽略大小写
并去重；拒绝协议、端口、通配符、空域名段和非法 DNS 标签。

- `GET /api/v1/admin/account-settings/captcha` 签发 `action=configuration_test` 的 challenge。
- `POST /api/v1/admin/account-settings/captcha/verify` 接收 `{captcha_id,captcha_code}`，返回 `{verified:true}`。

两者均要求后台会话及 `security.manage` 权限，分别限制每 IP 5 次/分钟。测试使用当前已保存配置，
凭据不能用于登录/注册；公开 CAPTCHA 接口拒绝 `configuration_test`。普通签发另受每 IP/action
20 次/分钟、所有用途共用每 IP 60 次/分钟限制；所有验证每 IP 60 次/分钟。Cloudflare 的本地测试
密钥不返回 action/cdata，无法通过严格绑定校验；完整测试需使用允许域名的实际组件密钥。

## 账号与邮件策略配置

仅公网版管理员可使用 `GET /api/v1/admin/account-settings` 和
`PUT /api/v1/admin/account-settings`。写请求检查后台管理员会话及请求来源，提交
`{revision, settings}`。成功响应包含新 `revision` 和规范化的 `settings`，不会回显写入的密钥。版本冲突返回 `409 account_settings_revision_conflict`，非法范围或缺少 SMTP/Turnstile/MFA 所需部署凭据
返回 400。此账号策略接口仅在公网版开放，CLI 凭据不能访问。

配置涵盖注册、找回密码、登录限流、会话上限、令牌时效、SMTP 非密钥参数、人机验证与
双重验证策略，以及注册和账号邮件验证码的有效期、重发冷却、统计窗口、发送额度、尝试上限。
邮件设置新增 `mail_provider=smtp|brevo|mailjet|ses`（默认 `smtp`）、`ses_region`
（默认 `us-east-1`）和 `mail_hourly_limit`（全站小时额度，1–100000，默认 100）。
Brevo/Mailjet 固定服务商主机并强制 STARTTLS/587，SES 根据区域生成 SMTP 主机；自定义 SMTP
沿用 `smtp_host`、`smtp_port`、`smtp_tls`。每家服务商独立保存加密的 `username` 与 `password`（通过 `secret_updates.mail_credentials.<provider>` 写入，普通 settings 不接受账号字段）：
Brevo 填 SMTP login/SMTP Key；Mailjet 填 API Key/Secret Key；SES 填区域 SMTP 凭据。
服务商要求发件人和完整凭据，新增站点使用服务默认值。

新增 `settings.name_policy`，包含 `username_keywords`（用户名禁用关键词数组）与
`display_name_keywords`（显示名称禁用关键词数组）。每组最多 128 个关键词，每个最多 64 个字符；
拒绝空白、无有效文字、控制字符和规范化后重复的关键词；空数组表示取消对应限制。
校验采用不区分大小写的包含匹配，Unicode NFKC 规范化后去除空格、标点和零宽等分隔符。
用户原始显示文字保持不变，不执行正则表达式，也不宣称覆盖所有 Unicode 同形异义字符。
注册、前台个人资料修改、后台用户创建及改名均由服务端执行校验，分别返回
`400 reserved_username` 或 `400 reserved_display_name`，错误消息可直接显示。
已有名称未变时不重新判为违规；现有管理员可以继续登录和编辑非名称资料。
登录不检查禁用词，部署初始化管理员、离线导入不属于用户改名接口。
设置保存后立即生效，适用于后续新名称；本地版使用相同的账号策略接口与权限校验。

保存至 `server_records` 的 `account-settings` 记录，后台 SSE 通过 `account_settings` 通知变更；
公开 `site.auth` 只包含注册、邮箱验证和密码恢复可用性。配置内容和部署密钥不进入公开投影，
管理员响应中的 `secrets` 也仅为是否已配置的布尔值。

MFA 主加密密钥、数据库连接不接受此接口修改；SMTP 密码和 Turnstile 服务端密钥通过下述 `secret_updates` 更新。
业务策略从服务默认值初始化，此后只由系统设置维护；启动环境不再导入或覆盖 SMTP、Turnstile、验证码、会话、调试注册码等业务参数。数据库连接、主加密密钥及其他启动依赖仍由部署配置管理。
新时效用于新签发的令牌或邮件证明，旧证明保留已记录的截止时间；尝试耗尽后不可恢复使用。

账号策略 PUT `/api/v1/admin/account-settings` 可带 `secret_updates`，其字段包括
`mail_credentials` 和 `turnstile_secret`、`clear_turnstile_secret`。`mail_credentials` 按 `smtp`、`brevo`、`mailjet`、`ses` 分组，每组接受 `username`、`password`、`clear_username`、`clear_password`。
密钥字段省略或空字符串表示保留；清除需显式传对应布尔值 true，不能与替换同时操作。切换邮件服务商保留各家独立凭据，不向其他服务商复用；验证失败则原配置不变。
此接口检查管理员身份、后台会话、CSRF 来源和配置 revision；GET/SSE 只返回配置状态。

敏感字段 GET/SSE 只返回 `secrets.mail_credentials.<provider>.username`、`secrets.mail_credentials.<provider>.password`、`secrets.turnstile_secret`
布尔状态，普通配置和输入框不回显保存值；公开 Turnstile Site Key 不属于服务端秘密。
仅接受当前账号设置记录结构；不在启动时迁移明文 SMTP 账号或补建缺失的 secrets。
旧记录应在升级前离线处理；格式无效时返回错误，保留原记录不自动改写。

`GET/PUT /api/v1/admin/server-config` 的 editable/request 增加 `audit_retention_days`：0 永久保留，
1–3650 天；省略时保留当前值。公网修改此字段除 `server.manage` 还需 `audits.manage`。
网络、上传和保留策略先校验并持久化，再原子发布到运行配置与 SSE；无效请求不改变运行值。
审计清理任务每小时读取最新策略，修改无需重启。本地版也可通过该系统设置维护保留策略。

`POST /api/v1/admin/account-settings/mail/test` 接受与策略保存相同的 `{revision, settings, secret_updates}`，以 `settings.mail_provider` 选择要测试的服务商。
测试当前草稿，留空凭据使用该服务商已保存的值，不写入设置、不发送邮件；只执行 SMTP 连接、TLS、认证和 NOOP 检查。
接口要求后台会话、来源校验和 `security.manage`；每管理员每分钟最多 5 次、每 IP 最多 10 次，超限返回 429 和 Retry-After，整体超时 15 秒。
版本冲突返回 409；连接和认证错误返回通用错误，不返回服务商原始诊断或凭据。审计动作为 `system.mail.test`。

## 管理响应与内部诊断

公网管理接口仍要求独立的 `admin-web` 管理员会话；未增加密码或 MFA 二次验证。
设备列表、会话列表和 SSE 不返回控制命令或设备注册/绑定凭据；设备编辑详情保留授权维护所需配置。
电源操作各平台均返回通用结果，不回显执行命令。数据库及系统调用的 5xx 响应使用通用消息；
原始错误留在服务器日志，响应 `X-Request-ID` 与审计记录关联，供排障查询。
运行状态、TFTP、OTA 和会话历史的错误字段仅保留失败状态及安全提示，不直接输出底层诊断正文。
接口继续设置 `Cache-Control: no-store`。本地版保留最小响应模型，允许匿名 HTTP 使用。

## 角色能力与自动分配

`GET /api/v1/admin/permissions` 返回固定能力目录：`code/name/description/group/requires`。
角色新增请求使用 `{name,description,permissions,allocation_policy}`，编辑还必须提交当前 `revision`（冲突返回 `409 role_revision_conflict`），不再用单个布尔开关编辑全部权限。
`allocation_policy` 为 `{max_duration_minutes,max_concurrent_sessions,min_available_minutes,board_types}`，
默认最长 480 分钟、每用户同板型并发 2 台、最少 30 分钟、板型不限；时长允许 1–1440，并发允许 1–16，最短时长不能超过最大时长。并发统计整个申请时段内同一板型的预约峰值，包含人工批准的预约，不同板型分别计算。
能力代码、依赖及使用限制均由后端验证；未知代码拒绝，新增操作能力会自动包含其只读依赖。
角色响应保留 `administrator` 作为 `system.admin` 的结果标记，并返回能力数组和使用规则。
`GET /api/v1/auth/me` 与前台 profile 返回 `permissions/can_access_admin/allocation_policy`。

管理入口要求独立的 `admin-web` 会话和 `console.access`，再按接口的只读/管理能力授权；
`system.admin` 保留完整管理员访问。只有设备只读权限不能读取含控制命令的单设备编辑详情。
SSE 同样逐主题过滤，伪造 `topics/list_view/board_editor_id` 不能取得其他权限数据。
授权者不能授予自身未拥有的权限，不能维护更高权限用户或角色；内置权限不可修改，不能修改自己的角色权限。
角色能力或使用规则改变会原子撤销该角色旧凭据；已审核通过的预约保留原时段，更新名称、说明不撤销凭据。

预置角色为 `admin`（管理员，`system.admin`）、`member`（普通用户，`board.use`、`rental.request`）、
`advanced`（高级用户，在普通用户基础上仅增加 `board.instant`）。新注册用户仍默认分配 `member`，
升级不自动提升现有用户权限。高级用户没有管理后台权限，内置角色的状态、权限和使用限制不可修改，也不可删除。

`board.use` 允许使用当前有效租赁，`rental.request` 允许提交申请，`board.instant` 使符合策略的申请自动通过，并依赖前两项权限。
所有前台用户统一调用 `POST /api/v1/account/rental-requests`，提交 `board_id,starts_at,ends_at,notes`。返回 201 及 `{id,status,rental_id,decision_note}`：`status` 为 `pending` 或 `auto_approved`，待审时 `rental_id=null`。
自动审批需同时满足设备的 `allow_instant_use`、角色板型范围、最短/最长时长和整个申请窗口内每用户同板型的峰值预约并发限制。超出免审批范围的有效申请仍可进入人工审核。`decision_note` 说明未自动通过的具体原因（设备开关、板型范围、最短/最长时长或并发上限），并保存到申请记录供前后台查看。
已通过的租赁不得重叠，判定为 `[starts_at,ends_at)`；相邻时段允许交接，不能因该板已有其他租赁而拒绝无冲突的时段。最终写入在同一事务中检查用户/角色版本、开发板冲突及并发，失败不留下部分申请或分配。
自动审批创建与人工审批相同的 `source='scheduled'` 预约，并保留用户选择的完整时段；CLI 会话结束和服务重启不缩短预约。
成员申请的 `starts_at` 不得早于服务端校验时的 UTC 时间，不提供隐式时钟偏差宽限。提交入口及事务写入前均重新检查；回填过去时间或等待锁期间开始时间已过的请求返回 `400`，不会留下申请或租赁记录。前端在提交和确认时提示重新选择未来时段。管理员维护既有租赁不受此成员申请限制影响。
`POST /api/v1/sessions` 只接受已通过且当前生效的租赁，不再隐式分配免审批设备。前台直接领取接口已移除。

前台设备列表、详情、申请选项及租赁记录的名称按当前用户资格显示“（免审批）”。标识仅说明设备开关和角色范围允许；时长或并发仍由提交时检查。申请时长不在角色范围内时，前台提示并确认是否继续转人工审核。申请说明限制为 2000 个 UTF-16 代码单元，与浏览器 `maxLength` 一致。

`DELETE /api/v1/account/rentals/{id}`：用户取消自己的未开始租赁或提前结束当前租赁，成功返回 204；他人的、已取消或已结束的租赁返回 404。操作释放预约及并发额度，并撤销该租赁下的设备会话，前台操作前提示确认。结束 CLI 会话本身仍保留预约；申请撤回接口仅处理待审核申请。

管理员日历投影在 `rental_editor.bookings` 中返回租赁 ID、起止时间及租赁人标签。
`GET /api/v1/account/availability` 与成员 SSE 的 `availability` 只返回 `{board_id,starts_at,ends_at,status}`，按查询范围裁剪并合并相邻占用段；不返回租赁 ID、标签、用户及备注。成员日历只能选空闲时段。
租赁与账号接口仅适用于公网版；本地版返回 404。

`GET/PUT/DELETE /api/v1/admin/boards/{id}/device-connection` 要求 `devices.manage`。
管理端 GET 与 PUT 返回 `{board_id, incarnation, revision, configured, endpoint, ca_pem}`。
没有认证记录时 `configured=false`、`revision=0`，地址和 CA 均为 `null`。
每次 PUT 和 DELETE 都必须将 GET 的 `incarnation` 作为 `expected_incarnation` 提交，
分别放在 JSON 正文和查询参数中。与下方设备文档共用父设备校验规则。

PUT 字段还包括 `endpoint`（内网 IP 的 HTTP 来源，或 HTTPS 来源）、`token`（可选，后续空值保留已有凭据）、`ca_pem`（可选 HTTPS CA PEM）和更新已有配置时的 `expected_revision`。删除时通过查询参数提交 `expected_revision`。版本不一致返回 `409 Conflict` 和 `device_connection_revision_conflict`。
首次创建省略 `expected_revision`，已有配置不能通过省略版本覆盖。版本由数据库单调分配，删除后重新创建也不会复用旧版本。客户端直接使用返回值，无需推算下一版本。
接口从不返回 token 或密文。凭据用部署主密钥加密后写入数据库。
设备 HTTP 地址仅接受内网 IP，不跟随重定向或系统代理；HTTPS 仍校验证书。启用 UDP 发现后使用报文来源内网 IP 和上报端口核验当前 v7 设备。v7 内核、initramfs 和 OTA 使用服务器主动 HTTP PUT，不要求固件从公网 HTTPS 下载。

`GET /device-files/{file_id}?token=...` 使用独立随机文件凭据，数据库仅存摘要；凭据绑定文件 ID 并在 60 秒后过期。
结束或释放的会话不能下载，错误/过期凭据返回 401。该接口支持 Range 和有界流式读取，并返回 `Cache-Control: no-store`。
会话文件元数据和 256 KiB 内容块事务性保存在数据库中；磁盘暂存不是持久存储，串口缓存可从数据库重建。
内核上传从接收第一个数据块之前开始检查并发、超时和会话取消，校验失败不发布文件。


## 公开设备文档

设备认证和文档客户端升级时，必须重新打开编辑器，读取管理端的父设备身份。
缺失或空白的 `expected_incarnation` 返回 400，设备不存在返回 404，同名重建返回
`409 board_incarnation_conflict`。此时禁止用新身份重试旧草稿，必须明确打开新设备。
仅修改开发板备注等普通字段不会使子版本失效。并发首次创建只允许一个成功。

- `GET /api/v1/site/device-documents/{id}`：匿名读取已登记设备的公开文档；未知设备返回 404。
- `GET /api/v1/admin/device-documents/{id}` 需要后台 `devices.read`。返回 `{board_id, incarnation, revision, document}`，未创建时 `revision=0`、`document=null`。
- `PUT /api/v1/admin/device-documents/{id}`：需要后台 `devices.manage`，请求为
  `{expected_incarnation, revision, document}`。首次保存使用版本 0，后续提交已读取的版本。子版本冲突返回 `409 device_document_revision_conflict`，成功返回与管理端 GET 相同结构的快照。
- `document` 含 `title`、`summary`、`description`、`image_url`、`highlights: string[]`、
  `specifications: {name,value}[]`。只接受这些公开字段，不序列化 BoardConfig 或内部运维备注。
- 图片仅允许站内路径或 HTTPS；介绍为纯文本。最多 8 个亮点和 32 个参数，详情最多 16000 字节。
- `device_documents` 仅通知文档变更。公开摘要通过 `GET /api/v1/site/device-documents` 查询，
  公开详情接口返回 `{id,revision,document}`，省略内部写入令牌。

管理开发板摘要的 `power_management` 仅包含控制类型：`custom` 不返回命令，`zhongsheng_relay` 返回 `key`、`control` 和 `resolved_device_path`，`qemu` 返回 `virtual_device_id`。通信串口和继电器串口在启用配置之间互斥（包括可解析到同一物理端口的别名），禁用配置不占用端口；创建、修改和启用冲突返回 `409` / `serial_port_conflict` 并标明占用方。
