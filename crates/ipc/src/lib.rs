//! FileOps IPC crate: wire protocol, framing, validation, and pipe ACL security.

pub mod framing;
pub mod protocol;
pub mod security;
pub mod validation;

pub use framing::{decode_payload, encode_frame, read_frame, write_frame, IpcError};
pub use protocol::{
    ClientMessage, ConflictInfo, ConflictPolicy, ConflictResolution, DeleteChoice, DeleteMode,
    DeletePromptInfo, ErrorInfo, ErrorResolution, FailedItem, FileMetadataSummary, HistoryEntry,
    IoPriority, Language, MediaType, OperationKind, OperationOptions, OperationPhase,
    OperationProgress, OperationSummary, PerformanceMode, ServerMessage, ServiceStatusInfo,
    SymlinkPolicy, ThemePreference, UserSettings, VerificationMode, MAX_FRAME_SIZE,
    PIPE_BASE_NAME, PROTOCOL_VERSION,
};
pub use security::{
    create_user_only_security_descriptor, current_user_sid_string, user_pipe_name,
    PipeSecurityDescriptor,
};
pub use validation::{validate_client_message, validate_windows_path};

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use uuid::Uuid;

    use super::*;

    #[test]
    fn roundtrip_client_and_server_frames() -> Result<(), IpcError> {
        let req_id = Uuid::new_v4();
        let client_msg = ClientMessage::StartOperation {
            request_id: req_id,
            kind: OperationKind::Copy,
            sources: vec![r"C:\Users\Test\Desktop\file.txt".to_owned()],
            destination: Some(r"D:\Backup".to_owned()),
            delete_mode: None,
            options: OperationOptions::default(),
        };
        validate_client_message(&client_msg)?;

        let mut buf = Vec::new();
        write_frame(&mut buf, &client_msg)?;
        let mut cursor = Cursor::new(buf);
        let decoded: ClientMessage = read_frame(&mut cursor)?;
        assert_eq!(decoded, client_msg);

        let server_msg = ServerMessage::OperationAccepted {
            request_id: req_id,
            op_id: Uuid::new_v4(),
        };
        let mut sbuf = Vec::new();
        write_frame(&mut sbuf, &server_msg)?;
        let mut scursor = Cursor::new(sbuf);
        let sdecoded: ServerMessage = read_frame(&mut scursor)?;
        assert_eq!(sdecoded, server_msg);
        Ok(())
    }

    #[test]
    fn rejects_oversized_and_zero_frames() {
        let zero_frame = [0u8; 4];
        let mut c0 = Cursor::new(zero_frame);
        let err0 = read_frame::<_, ClientMessage>(&mut c0);
        assert!(matches!(err0, Err(IpcError::InvalidFrameSize(0))));

        let huge_len = ((MAX_FRAME_SIZE + 1) as u32).to_le_bytes();
        let mut c1 = Cursor::new(huge_len);
        let err1 = read_frame::<_, ClientMessage>(&mut c1);
        assert!(matches!(err1, Err(IpcError::InvalidFrameSize(_))));
    }

    #[test]
    fn rejects_path_traversal_and_relative_paths() {
        assert!(validate_windows_path(r"C:\Data\report.pdf").is_ok());
        assert!(validate_windows_path(r"\\?\C:\Very\Long\Path\file.bin").is_ok());
        assert!(validate_windows_path(r"\\nas01\share\folder").is_ok());
        assert!(validate_windows_path(r"\\?\UNC\nas01\share\folder").is_ok());

        assert!(validate_windows_path("").is_err());
        assert!(validate_windows_path("relative\\path.txt").is_err());
        assert!(validate_windows_path(r"C:\Data\..\Secret\a.txt").is_err());
        assert!(validate_windows_path("C:\\Data\\bad\0file.txt").is_err());
    }

    #[test]
    fn validates_start_operation_requirements() {
        let missing_dest = ClientMessage::StartOperation {
            request_id: Uuid::new_v4(),
            kind: OperationKind::Copy,
            sources: vec![r"C:\a.txt".to_owned()],
            destination: None,
            delete_mode: None,
            options: OperationOptions::default(),
        };
        assert!(validate_client_message(&missing_dest).is_err());

        let missing_del_mode = ClientMessage::StartOperation {
            request_id: Uuid::new_v4(),
            kind: OperationKind::Delete,
            sources: vec![r"C:\a.txt".to_owned()],
            destination: None,
            delete_mode: None,
            options: OperationOptions::default(),
        };
        assert!(validate_client_message(&missing_del_mode).is_err());
    }

    #[test]
    fn builds_user_sid_pipe_and_security_descriptor() -> Result<(), IpcError> {
        let pipe_name = user_pipe_name()?;
        assert!(pipe_name.starts_with(r"\\.\pipe\FileOpsService_S-1-"));

        let sd = create_user_only_security_descriptor()?;
        let attrs = sd.as_security_attributes();
        assert!(!attrs.lpSecurityDescriptor.is_null());
        Ok(())
    }

    #[test]
    fn roundtrip_delete_prompt_and_choice_messages() -> Result<(), IpcError> {
        let op_id = Uuid::new_v4();
        let prompt_id = Uuid::new_v4();
        let start_del = ClientMessage::StartOperation {
            request_id: Uuid::new_v4(),
            kind: OperationKind::Delete,
            sources: vec![r"C:\Temp\sample.txt".to_owned()],
            destination: None,
            delete_mode: Some(DeleteMode::Ask),
            options: OperationOptions::default(),
        };
        validate_client_message(&start_del)?;

        let prompt_msg = ServerMessage::DeletePrompt(DeletePromptInfo {
            op_id,
            prompt_id,
            sources: vec![r"C:\Temp\sample.txt".to_owned()],
            item_count: 1,
        });
        let mut sbuf = Vec::new();
        write_frame(&mut sbuf, &prompt_msg)?;
        let decoded_prompt: ServerMessage = read_frame(&mut Cursor::new(sbuf))?;
        assert_eq!(decoded_prompt, prompt_msg);

        let resolve_msg = ClientMessage::ResolveDelete {
            op_id,
            prompt_id,
            choice: DeleteChoice::Permanent,
        };
        validate_client_message(&resolve_msg)?;
        let mut cbuf = Vec::new();
        write_frame(&mut cbuf, &resolve_msg)?;
        let decoded_resolve: ClientMessage = read_frame(&mut Cursor::new(cbuf))?;
        assert_eq!(decoded_resolve, resolve_msg);
        Ok(())
    }
}
