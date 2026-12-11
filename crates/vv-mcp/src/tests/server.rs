use super::*;
use rmcp::ClientHandler;
use rmcp::model::{CallToolRequestParams, ClientConfig};

#[derive(Clone, Default)]
struct Client;

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

fn text(result: &CallToolResult) -> &str {
    result.content[0]
        .as_text()
        .map(|t| t.text.as_str())
        .unwrap()
}

#[tokio::test]
async fn tools_are_listed_with_schemas_and_errors_are_tool_errors() {
    let (handle, inbox) = channel(|| {});
    let host = std::thread::spawn(move || {
        run_headless(Session::default(), inbox);
    });
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let service = VenturiServer::new(handle).serve(server_io).await?;
        service.waiting().await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    });
    let client = Client.serve(client_io).await.unwrap();

    let info = client.peer_info().unwrap();
    assert_eq!(info.server_info.as_ref().unwrap().name, "venturi");
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 43);
    let delete_ranges = tools.iter().find(|t| t.name == "delete_ranges").unwrap();
    assert!(delete_ranges.input_schema.contains_key("properties"));
    let cut_words = tools.iter().find(|t| t.name == "cut_words").unwrap();
    assert!(cut_words.input_schema.contains_key("properties"));

    let project = client
        .call_tool(CallToolRequestParams::new("get_project"))
        .await
        .unwrap();
    assert_eq!(project.is_error, Some(false));
    assert!(text(&project).contains("\"timelines\":[]"));

    let failed = client
        .call_tool(
            CallToolRequestParams::new("get_timeline").with_arguments(
                serde_json::json!({ "timeline_id": "5" })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true));
    assert_eq!(text(&failed), "unknown timeline id \"5\"");

    client.cancel().await.unwrap();
    let _ = server.await;
    host.join().unwrap();
}

fn prompt_text(result: &rmcp::model::GetPromptResult) -> &str {
    assert_eq!(result.messages.len(), 1);
    assert_eq!(result.messages[0].role, Role::User);
    result.messages[0]
        .content
        .as_text()
        .map(|t| t.text.as_str())
        .unwrap()
}

#[test]
fn the_instructions_hold_the_recipe() {
    assert!(RECIPE.starts_with("1. `transcribe` the timeline"));
    assert!(RECIPE.contains("\n4. `transcribe` again"));
    assert!(INSTRUCTIONS.contains(&format!(
        "To clean a recording (pauses, retakes, false starts):\n{RECIPE}\n\n"
    )));
}

#[tokio::test]
async fn the_clean_recording_prompt_puts_the_recipe_in_a_user_message() {
    use rmcp::model::GetPromptRequestParams;
    let (handle, inbox) = channel(|| {});
    let host = std::thread::spawn(move || {
        run_headless(Session::default(), inbox);
    });
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let service = VenturiServer::new(handle).serve(server_io).await?;
        service.waiting().await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    });
    let client = Client.serve(client_io).await.unwrap();
    let info = client.peer_info().unwrap();
    assert!(info.capabilities.prompts.is_some());
    assert!(info.capabilities.tools.is_some());

    let prompts = client.list_all_prompts().await.unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].name, "clean_recording");
    assert_eq!(
        prompts[0].description.as_deref(),
        Some("Clean a recording: remove pauses, retakes, false starts and fillers from a timeline")
    );
    let arguments = prompts[0].arguments.as_ref().unwrap();
    assert_eq!(arguments.len(), 1);
    assert_eq!(arguments[0].name, "timeline");
    assert_eq!(arguments[0].required, Some(false));
    assert!(
        arguments[0]
            .description
            .as_ref()
            .unwrap()
            .contains("only one")
    );

    let plain = client
        .get_prompt(GetPromptRequestParams::new("clean_recording"))
        .await
        .unwrap();
    let text = prompt_text(&plain);
    assert!(text.starts_with("Clean the recording on the timeline of the open project"));
    assert!(text.contains("summary of what was removed and why"));
    assert!(text.ends_with(&format!("\n\n{RECIPE}")));

    let named = client
        .get_prompt(
            GetPromptRequestParams::new("clean_recording").with_arguments(
                serde_json::json!({ "timeline": "Intervista" })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    let text = prompt_text(&named);
    assert!(text.starts_with("Clean the recording on timeline `Intervista`:"));
    assert!(text.ends_with(&format!("\n\n{RECIPE}")));

    let unknown = client
        .get_prompt(GetPromptRequestParams::new("tidy_up"))
        .await
        .unwrap_err();
    match unknown {
        rmcp::ServiceError::McpError(error) => {
            assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert!(error.message.contains("tidy_up"), "{}", error.message);
        }
        other => panic!("not an MCP error: {other}"),
    }

    client.cancel().await.unwrap();
    let _ = server.await;
    host.join().unwrap();
}

#[test]
fn a_blank_timeline_argument_is_no_argument() {
    assert_eq!(clean_recording_text(Some(" ")), clean_recording_text(None));
}

#[test]
fn a_timeline_argument_goes_in_as_given() {
    assert!(clean_recording_text(Some(" Take ")).contains("timeline ` Take `"));
}
