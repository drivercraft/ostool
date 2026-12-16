# Linux Local 图形作业

## 1. 启动和配对

`ostool studio --doctor` 连接本用户的 Local 服务并列出实例 ID 和能力。交互客户端要求服务提供 `managed_interactive_v1`、`uart_attach_v1`、`display_v1` 和 `input_owner_v1`。普通前台运行继续使用原来的连接与取消规则。旧进程缺少能力时，先检查活动会话，待其结束后用 `ostool service stop` 退出旧进程。

### 1.1 浏览器连接

在开发机上执行 `ostool studio --listen 127.0.0.1:7840`，远程浏览器通过下面的 SSH 转发打开 `http://127.0.0.1:7840/`。若客户端使用端口 8840，同时指定 `--browser 127.0.0.1:8840` 并修改转发左侧端口。

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:7840:127.0.0.1:7840 linux-dev
```

在浏览器输入终端显示的一次性码。码在 120 秒后失效，最多尝试五次。重复同一条启动命令可为另一个标签页配对。令牌仅保存于当前标签页，最长八小时。仅向有权查看串口、操作和停止所选作业的人提供配对码。未指定工作区时可以访问所有本地交互作业。保留原有无参数的 `ostool studio` 作为管理页面入口。

## 2. 作业所有权

原生构建工具通过 `ostool studio --submit FILE` 提交版本 1 的 JSON，字段为 `version`、`elf`、`config` 和 `project`。只有可信本机调用者可提供 QEMU 配置。服务在启动前将 x86_64 UEFI 配置中的磁盘、固件和 EFI 启动文件复制到私有目录，返回的 `job_id` 表示启动交接完成。配套回执写入输入文件旁的 `.receipt.json`。浏览器没有提交任意启动参数的入口。

### 2.1 观察与控制

`interactive::launch` 使用原有调度器、作业记录和进程组。RFB 读取器维护一份最新画面，浏览器按版本取 PNG。串口由服务单独读取，保留 256 KiB 尾部和最多 64 MiB 的归档。前台任务及未迁移的板卡不开放此交互入口。

```sh
ostool job --server local://service/ inspect JOB_ID
ostool job --server local://service/ attach JOB_ID --observe
ostool job --server local://service/ wait JOB_ID --until attention --json
ostool job --server local://service/ frame JOB_ID --output frame.png
ostool job --server local://service/ cancel JOB_ID
```

引导检查完成后，`input::Console` 才允许获取控制权。原生客户端通过 `job input JOB_ID` 从标准输入读取单个 JSON 动作。先提交 `{"type":"claim"}`，将返回的 token 用于 key、pointer、heartbeat 和 release。指针还要携带当前画面的 generation。人工接管会撤销原生写权。五秒无心跳或分辨率改变时释放已按下的键和按钮。重新连接默认旁观。

### 2.2 故障与回退

无观察者五分钟或总时长达到三十分钟时停止作业。服务退出会结束受管进程，不自动重启客户机。作业结束后在服务目录的 `runs/JOB_ID` 查看 UART、QEMU 诊断、末帧及终态。检查 `cleanup_error` 后再判断资源是否释放。回退时先结束本次作业，再恢复旧 CLI 和服务。无需迁移原有前台作业配置。

## 3. 项目工作台接入

项目后端执行 `ostool studio --listen 127.0.0.1:0 --workspace UUID --json`，从标准输出读取 `url` 和 `ticket`。一次性码只能交给该地址的 `POST /pair`，请求体为 JSON 字符串。每个浏览器会话使用独立 Bearer 令牌，代理须验证浏览器来源，且不得记录或转发配对信息给其他项目。

`project.workspace` 是本机可信调用方提交的分组标识。监听器对作业列表及单个作业的画面、串口、输入和取消请求执行相同匹配。使用端口 0 时由系统分配端口，后续配对可复用返回的监听地址。独立控制台仅展示设备作业。任务依赖、流程进度和用户反馈由调用方保存。
