# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.12.0...ostool-server-v0.12.1) - 2026-12-31

### Fixed

- *(ostool-server)* show device documents only in the public edition ([#248](https://github.com/drivercraft/ostool/pull/248))

## [0.12.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.11.3...ostool-server-v0.12.0) - 2026-12-30

### Added

- *(ostool-server)* add PostgreSQL persistence and authenticated board rentals ([#224](https://github.com/drivercraft/ostool/pull/224))

## [0.11.3](https://github.com/drivercraft/ostool/compare/ostool-server-v0.11.2...ostool-server-v0.11.3) - 2026-12-29

### Added

- *(ostool)* deliver Arm64 Images and optional device trees over HTTP boot ([#244](https://github.com/drivercraft/ostool/pull/244))

## [0.11.2](https://github.com/drivercraft/ostool/compare/ostool-server-v0.11.1...ostool-server-v0.11.2) - 2026-12-24

### Other

- update Cargo.lock dependencies

## [0.11.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.11.0...ostool-server-v0.11.1) - 2026-12-23

### Other

- update Cargo.lock dependencies

## [0.11.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.10.1...ostool-server-v0.11.0) - 2026-12-15

### Other

- *(ostool)* 统一硬件运行时、资源调度与 Local / Lab 服务（#228） ([#230](https://github.com/drivercraft/ostool/pull/230))

## [0.10.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.10.0...ostool-server-v0.10.1) - 2026-11-11

### Other

- release ([#216](https://github.com/drivercraft/ostool/pull/216))

## [0.10.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.9.1...ostool-server-v0.10.0) - 2026-11-10

### Added

- *(httpboot)* adopt architecture-agnostic device protocol v7 ([#218](https://github.com/drivercraft/ostool/pull/218))

### Fixed

- *(httpboot)* verify kernel targets and delegate OTA validation ([#217](https://github.com/drivercraft/ostool/pull/217))
- *(ostool-server)* support stable multi-port USB serial identities ([#215](https://github.com/drivercraft/ostool/pull/215))

## [0.9.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.9.0...ostool-server-v0.9.1) - 2026-10-16

### Other

- update Cargo.lock dependencies

## [0.9.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.8.2...ostool-server-v0.9.0) - 2026-10-09

### Added

- *(ostool-server)* add automatic axloader serial binding ([#206](https://github.com/drivercraft/ostool/pull/206))

## [0.8.2](https://github.com/drivercraft/ostool/compare/ostool-server-v0.8.1...ostool-server-v0.8.2) - 2026-09-30

### Other

- update Cargo.lock dependencies

## [0.8.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.8.0...ostool-server-v0.8.1) - 2026-09-29

### Added

- *(ostool-server)* control axloader boot and OTA through device HTTP ([#198](https://github.com/drivercraft/ostool/pull/198))

## [0.8.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.7.3...ostool-server-v0.8.0) - 2026-09-28

### Added

- *(ostool-server)* add dedicated network throughput tests ([#197](https://github.com/drivercraft/ostool/pull/197))
- *(boot)* [**breaking**] add host initramfs handoff across runners ([#194](https://github.com/drivercraft/ostool/pull/194))

## [0.7.3](https://github.com/drivercraft/ostool/compare/ostool-server-v0.7.2...ostool-server-v0.7.3) - 2026-09-17

### Fixed

- *(board)* propagate serial failures and release failed sessions ([#190](https://github.com/drivercraft/ostool/pull/190))
- *(ostool-server)* isolate physical serial receive from the network executor ([#186](https://github.com/drivercraft/ostool/pull/186))

## [0.7.2](https://github.com/drivercraft/ostool/compare/ostool-server-v0.7.1...ostool-server-v0.7.2) - 2026-09-11

### Added

- *(ostool-server)* rebuild admin UI with realtime updates and unbound power control ([#183](https://github.com/drivercraft/ostool/pull/183))

### Fixed

- *(ostool-server)* isolate serial and websocket I/O with bounded queues ([#185](https://github.com/drivercraft/ostool/pull/185))

## [0.7.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.7.0...ostool-server-v0.7.1) - 2026-09-10

### Added

- Connect to specific board using --board-id ([#178](https://github.com/drivercraft/ostool/pull/178))

## [0.7.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.6.0...ostool-server-v0.7.0) - 2026-09-07

### Added

- *(ostool-server)* add network axloader control plane ([#179](https://github.com/drivercraft/ostool/pull/179))

## [0.6.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.5.0...ostool-server-v0.6.0) - 2026-08-03

### Added

- *(ostool)* enable rustls native TLS roots for tokio-tungstenite ([#161](https://github.com/drivercraft/ostool/pull/161))

### Fixed

- *(ostool-server)* retry failed session releases ([#162](https://github.com/drivercraft/ostool/pull/162))

## [0.5.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.4.3...ostool-server-v0.5.0) - 2026-07-27

### Added

- *(board)* share files over session HTTP ([#158](https://github.com/drivercraft/ostool/pull/158))

## [0.4.3](https://github.com/drivercraft/ostool/compare/ostool-server-v0.4.2...ostool-server-v0.4.3) - 2026-06-25

### Fixed

- *(uboot)* stabilize serial transfers ([#145](https://github.com/drivercraft/ostool/pull/145))

## [0.4.2](https://github.com/drivercraft/ostool/compare/ostool-server-v0.4.1...ostool-server-v0.4.2) - 2026-06-16

### Fixed

- *(ostool-server)* clear serial queue after session ([#135](https://github.com/drivercraft/ostool/pull/135))

## [0.4.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.4.0...ostool-server-v0.4.1) - 2026-06-16

### Fixed

- *(ostool-server)* extend Zhongsheng release delay ([#134](https://github.com/drivercraft/ostool/pull/134))

## [0.4.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.3.0...ostool-server-v0.4.0) - 2026-06-15

### Added

- Add UEFI HTTP boot support ([#121](https://github.com/drivercraft/ostool/pull/121))

## [0.3.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.2.1...ostool-server-v0.3.0) - 2026-05-22

### Other

- Add board-specific U-Boot load address configuration to ostool-server ([#109](https://github.com/drivercraft/ostool/pull/109))

## [0.2.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.2.0...ostool-server-v0.2.1) - 2026-05-21

### Other

- 添加 AGENTS 指南 ([#95](https://github.com/drivercraft/ostool/pull/95))

## [0.2.0](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.8...ostool-server-v0.2.0) - 2026-05-14

### Added

- 添加 U-Boot 网络模式配置（DHCP/静态IP） ([#101](https://github.com/drivercraft/ostool/pull/101))

## [0.1.8](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.7...ostool-server-v0.1.8) - 2026-04-15

### Other

- *(ostool)* CargoRunnerKind and clean up cargo_run calls ([#87](https://github.com/drivercraft/ostool/pull/87))

## [0.1.7](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.6...ostool-server-v0.1.7) - 2026-04-09

### Added

- add upload limits configuration for DTB and session files

## [0.1.6](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.5...ostool-server-v0.1.6) - 2026-04-08

### Added

- add session management features and update UI for session status

### Other

- add session deletion test for Zhongsheng relay boards with settle delay

## [0.1.5](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.4...ostool-server-v0.1.5) - 2026-04-07

### Other

- Use stable serial keys for relay power management

## [0.1.4](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.3...ostool-server-v0.1.4) - 2026-04-03

### Added

- enhance UI components and add board statistics in the management view
- add upgrade script for ostool-server installation

### Other

- Refactor serial configuration handling and update UI components

## [0.1.3](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.2...ostool-server-v0.1.3) - 2026-04-03

### Other

- Add integration tests for WebSocket session lifecycle management
- improve formatting and readability in various modules

## [0.1.2](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.1...ostool-server-v0.1.2) - 2026-04-02

### Added

- add board connect ([#76](https://github.com/drivercraft/ostool/pull/76))

### Fixed

- improve script robustness and update service unit template handling ([#75](https://github.com/drivercraft/ostool/pull/75))
- improve configuration cleanup process in installation script ([#74](https://github.com/drivercraft/ostool/pull/74))
- update README and service configuration for installation clarity ([#72](https://github.com/drivercraft/ostool/pull/72))

## [0.1.1](https://github.com/drivercraft/ostool/compare/ostool-server-v0.1.0...ostool-server-v0.1.1) - 2026-04-02

### Added

- enhance install script and server configuration management

### Other

- reorganize imports and improve code formatting in multiple files
- Improve ostool-server install flow
- update configuration handling in install script and remove default config writing from CLI
- release ([#68](https://github.com/drivercraft/ostool/pull/68))

## [0.1.0](https://github.com/drivercraft/ostool/releases/tag/ostool-server-v0.1.0) - 2026-04-02

### Added

- add remote support ([#67](https://github.com/drivercraft/ostool/pull/67))
- 添加英文 README 文件，提供项目概述和使用说明

### Fixed

- release frontend build and embedding flow ([#69](https://github.com/drivercraft/ostool/pull/69))

### Other

- 修复 README 中的 CI 徽章链接，更新为新的检查工作流
- add serial exit shortcut notes
- update doc
- 新配置文件，支持串口 ([#4](https://github.com/drivercraft/ostool/pull/4))
- doc
- add remote build doc
- add support for rockchip
- 修正文档
- update
- support arceos
- add arceos support
- Initial commit
