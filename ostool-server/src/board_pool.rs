use std::collections::{BTreeMap, BTreeSet};

use crate::config::BoardConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAllocationStatus {
    BoardTypeNotFound,
    NoAvailableBoard,
    DatabaseUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAllocationWithIdStatus {
    BoardTypeNotFound,
    BoardNotFound,
    BoardTypeMismatch {
        board_id: String,
        board_type: String,
        actual_board_type: String,
    },
    NoAvailableBoard,
    DatabaseUnavailable,
}

pub fn allocate_board(
    boards: &BTreeMap<String, BoardConfig>,
    leased_boards: &BTreeSet<String>,
    board_type: &str,
    required_tags: &[String],
) -> Result<BoardConfig, BoardAllocationStatus> {
    allocate_board_impl(boards, leased_boards, board_type, None, required_tags).map_err(|status| {
        match status {
            BoardAllocationWithIdStatus::BoardTypeNotFound => {
                BoardAllocationStatus::BoardTypeNotFound
            }
            BoardAllocationWithIdStatus::NoAvailableBoard => {
                BoardAllocationStatus::NoAvailableBoard
            }
            BoardAllocationWithIdStatus::DatabaseUnavailable => {
                BoardAllocationStatus::DatabaseUnavailable
            }
            BoardAllocationWithIdStatus::BoardNotFound
            | BoardAllocationWithIdStatus::BoardTypeMismatch { .. } => {
                unreachable!("board ID errors are impossible without a requested board ID")
            }
        }
    })
}

pub fn allocate_board_with_board_id(
    boards: &BTreeMap<String, BoardConfig>,
    leased_boards: &BTreeSet<String>,
    board_type: &str,
    board_id: &str,
    required_tags: &[String],
) -> Result<BoardConfig, BoardAllocationWithIdStatus> {
    let board_id = board_id.trim();
    allocate_board_impl(
        boards,
        leased_boards,
        board_type,
        Some(board_id),
        required_tags,
    )
}

fn allocate_board_impl(
    boards: &BTreeMap<String, BoardConfig>,
    leased_boards: &BTreeSet<String>,
    board_type: &str,
    board_id: Option<&str>,
    required_tags: &[String],
) -> Result<BoardConfig, BoardAllocationWithIdStatus> {
    candidates(boards, board_type, board_id, required_tags)?
        .into_iter()
        .find(|board| !leased_boards.contains(&board.id))
        .ok_or(BoardAllocationWithIdStatus::NoAvailableBoard)
}

pub(crate) fn candidates(
    boards: &BTreeMap<String, BoardConfig>,
    board_type: &str,
    board_id: Option<&str>,
    required_tags: &[String],
) -> Result<Vec<BoardConfig>, BoardAllocationWithIdStatus> {
    use ostool_core::board_pool::BoardAllocationWithIdStatus as Status;
    ostool_core::board_pool::candidates(boards, board_type, board_id, required_tags).map_err(
        |error| match error {
            Status::BoardTypeNotFound => BoardAllocationWithIdStatus::BoardTypeNotFound,
            Status::BoardNotFound => BoardAllocationWithIdStatus::BoardNotFound,
            Status::NoAvailableBoard => BoardAllocationWithIdStatus::NoAvailableBoard,
            Status::BoardTypeMismatch {
                board_id,
                board_type,
                actual_board_type,
            } => BoardAllocationWithIdStatus::BoardTypeMismatch {
                board_id,
                board_type,
                actual_board_type,
            },
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::{
        board_pool::{BoardAllocationWithIdStatus, allocate_board_with_board_id},
        config::{BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig},
    };

    fn board(id: &str, board_type: &str) -> BoardConfig {
        BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: id.to_string(),
            board_type: board_type.to_string(),
            tags: Vec::new(),
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Uboot(Default::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        }
    }

    #[test]
    fn allocate_board_uses_requested_board_id() {
        let boards = BTreeMap::from([
            ("demo-01".to_string(), board("demo-01", "demo")),
            ("demo-02".to_string(), board("demo-02", "demo")),
        ]);

        let allocated =
            allocate_board_with_board_id(&boards, &BTreeSet::new(), "demo", "demo-02", &[])
                .unwrap();

        assert_eq!(allocated.id, "demo-02");
    }

    #[test]
    fn allocate_board_rejects_busy_requested_board_id() {
        let boards = BTreeMap::from([("demo-01".to_string(), board("demo-01", "demo"))]);
        let leased_boards = BTreeSet::from(["demo-01".to_string()]);

        let err = allocate_board_with_board_id(&boards, &leased_boards, "demo", "demo-01", &[])
            .unwrap_err();

        assert_eq!(err, BoardAllocationWithIdStatus::NoAvailableBoard);
    }

    #[test]
    fn allocate_board_rejects_mismatched_requested_board_type() {
        let boards = BTreeMap::from([("demo-01".to_string(), board("demo-01", "other"))]);

        let err = allocate_board_with_board_id(&boards, &BTreeSet::new(), "demo", "demo-01", &[])
            .unwrap_err();

        assert_eq!(
            err,
            BoardAllocationWithIdStatus::BoardTypeMismatch {
                board_id: "demo-01".to_string(),
                board_type: "demo".to_string(),
                actual_board_type: "other".to_string(),
            }
        );
    }
}
