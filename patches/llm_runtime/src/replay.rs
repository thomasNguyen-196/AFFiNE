use llm_adapter::core::{CoreContent, CoreMessage, CoreRole};

use crate::{AccumulatedToolCall, ToolResultMessage};

pub fn append_tool_turns(
  messages: &mut Vec<CoreMessage>,
  tool_calls: &[AccumulatedToolCall],
  tool_results: &[ToolResultMessage],
) {
  messages.push(CoreMessage {
    role: CoreRole::Assistant,
    content: tool_calls
      .iter()
      .map(|call| CoreContent::ToolCall {
        call_id: call.id.clone(),
        name: call.name.clone(),
        arguments: call.args.clone(),
        thought: call.thought.clone(),
        signature: call.signature.clone(),
      })
      .collect(),
  });

  for result in tool_results {
    messages.push(CoreMessage {
      role: CoreRole::Tool,
      content: vec![CoreContent::ToolResult {
        call_id: result.call_id.clone(),
        output: result.output.clone(),
        is_error: result.is_error,
      }],
    });
  }
}

#[cfg(test)]
mod tests {
  use llm_adapter::{
    backend::BackendRequestLayer,
    core::{CoreContent, CoreMessage, CoreRequest, CoreRole, StreamEvent},
    protocol::gemini::request::encode,
    stream::parse_gemini_stream,
  };
  use serde_json::json;

  use super::append_tool_turns;
  use crate::{AccumulatedToolCall, ToolResultMessage};

  #[test]
  fn should_replay_assistant_and_tool_messages() {
    let mut messages = vec![CoreMessage {
      role: CoreRole::User,
      content: vec![CoreContent::Text {
        text: "read doc".to_string(),
      }],
    }];

    append_tool_turns(
      &mut messages,
      &[AccumulatedToolCall {
        id: "call_1".to_string(),
        name: "doc_read".to_string(),
        args: json!({ "doc_id": "a1" }),
        raw_arguments_text: Some("{\"doc_id\":\"a1\"}".to_string()),
        argument_parse_error: None,
        thought: Some("need context".to_string()),
        signature: Some("sig_1".to_string()),
      }],
      &[ToolResultMessage {
        call_id: "call_1".to_string(),
        output: json!({ "markdown": "# doc" }),
        is_error: Some(false),
      }],
    );

    assert_eq!(messages.len(), 3);
    assert!(matches!(messages[1].role, CoreRole::Assistant));
    assert!(matches!(
      &messages[1].content[0],
      CoreContent::ToolCall { signature: Some(signature), .. } if signature == "sig_1"
    ));
    assert!(matches!(messages[2].role, CoreRole::Tool));
  }
  #[test]
  fn should_replay_streamed_gemini_signature_result_into_next_request() {
    let chunk = json!({
      "responseId": "gem_stream_sig",
      "candidates": [{
        "content": { "parts": [{
          "functionCall": { "id": "fc_1", "name": "doc_read", "args": { "docId": "a1" } },
          "thoughtSignature": "sig_fc"
        }] },
        "finishReason": "STOP"
      }]
    });
    let raw = format!("data: {}\n\ndata: [DONE]\n\n", serde_json::to_string(&chunk).unwrap());
    let call = parse_gemini_stream(&raw).unwrap().into_iter().find_map(|event| match event {
      StreamEvent::ToolCall { call_id, name, arguments, thought, signature } => {
        Some(AccumulatedToolCall {
          id: call_id,
          name,
          args: arguments,
          raw_arguments_text: None,
          argument_parse_error: None,
          thought,
          signature,
        })
      }
      _ => None,
    }).unwrap();

    let call_id = call.id.clone();
    let mut messages = vec![CoreMessage {
      role: CoreRole::User,
      content: vec![CoreContent::Text { text: "read doc".to_string() }],
    }];
    append_tool_turns(
      &mut messages,
      &[call],
      &[ToolResultMessage {
        call_id,
        output: json!({ "markdown": "# doc" }),
        is_error: Some(false),
      }],
    );

    let next = encode(
      &CoreRequest {
        model: "gemini-2.5-flash".to_string(),
        messages,
        stream: false,
        max_tokens: None,
        temperature: None,
        tools: Vec::new(),
        tool_choice: None,
        include: None,
        reasoning: None,
        response_schema: None,
      },
      false,
      BackendRequestLayer::GeminiApi,
      "https://generativelanguage.googleapis.com/v1beta",
    );

    assert_eq!(next["contents"][1]["role"], "model");
    assert_eq!(next["contents"][1]["parts"][0]["thoughtSignature"], "sig_fc");
    assert_eq!(next["contents"][2]["parts"][0]["functionResponse"]["name"], "doc_read");
    assert_eq!(next["contents"][2]["parts"][0]["functionResponse"]["response"]["output"]["markdown"], "# doc");
  }
}
