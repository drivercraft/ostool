use std::collections::BTreeMap;

use crate::config::BoardConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAllocationStatus {
    BoardTypeNotFound,
    NoAvailableBoard,
    DatabaseUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAllocationWithIdStatus {
    AccessDenied,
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

pub fn candidates(
    boards: &BTreeMap<String, BoardConfig>,
    board_type: &str,
    board_id: Option<&str>,
    required_tags: &[String],
) -> Result<Vec<BoardConfig>, BoardAllocationWithIdStatus> {
    if let Some(board_id) = board_id {
        let board = boards
            .get(board_id)
            .ok_or(BoardAllocationWithIdStatus::BoardNotFound)?;
        if board.board_type != board_type {
            return Err(BoardAllocationWithIdStatus::BoardTypeMismatch {
                board_id: board_id.to_string(),
                board_type: board_type.to_string(),
                actual_board_type: board.board_type.clone(),
            });
        }
        if board.disabled || !required_tags.iter().all(|tag| board.tags.contains(tag)) {
            return Err(BoardAllocationWithIdStatus::NoAvailableBoard);
        }
        return Ok(vec![board.clone()]);
    }

    let matching_boards = boards
        .values()
        .filter(|board| !board.disabled)
        .filter(|board| board.board_type == board_type)
        .filter(|board| required_tags.iter().all(|tag| board.tags.contains(tag)))
        .collect::<Vec<_>>();

    if matching_boards.is_empty() {
        let board_type_exists = boards
            .values()
            .any(|board| !board.disabled && board.board_type == board_type);
        return Err(if board_type_exists {
            BoardAllocationWithIdStatus::NoAvailableBoard
        } else {
            BoardAllocationWithIdStatus::BoardTypeNotFound
        });
    }

    Ok(matching_boards.into_iter().cloned().collect())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{
        board_pool::{BoardAllocationWithIdStatus, candidates},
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

        let allocated = candidates(&boards, "demo", Some("demo-02"), &[]).unwrap();

        assert_eq!(allocated[0].id, "demo-02");
    }

    #[test]
    fn rejects_unmatched_tags() {
        let boards = BTreeMap::from([("demo-01".to_string(), board("demo-01", "demo"))]);

        let err = candidates(&boards, "demo", Some("demo-01"), &["other".into()]).unwrap_err();

        assert_eq!(err, BoardAllocationWithIdStatus::NoAvailableBoard);
    }

    #[test]
    fn allocate_board_rejects_mismatched_requested_board_type() {
        let boards = BTreeMap::from([("demo-01".to_string(), board("demo-01", "other"))]);

        let err = candidates(&boards, "demo", Some("demo-01"), &[]).unwrap_err();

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
