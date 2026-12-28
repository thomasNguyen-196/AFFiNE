use std::sync::{Arc, Mutex};

use y_octo::{Doc, DocOptions, ReadDoc, ReadError, ReadLimits, TransactionMut};

use super::ParseError;

fn workspace_root_read_limits() -> ReadLimits {
  ReadLimits {
    max_input_bytes: 256 * 1024 * 1024,
    max_structs: 16_000_000,
    max_clients: 1_000_000,
    max_collection_entries: 32_000_000,
    max_content_bytes: 256 * 1024 * 1024,
    ..ReadLimits::default()
  }
}

pub(super) fn is_empty_doc(binary: &[u8]) -> bool {
  binary.is_empty() || binary == [0, 0]
}

pub(super) fn load_doc(binary: &[u8], doc_id: Option<&str>) -> Result<Doc, ParseError> {
  if is_empty_doc(binary) {
    return Err(ParseError::InvalidBinary);
  }

  let options = match doc_id {
    Some(id) => DocOptions::new().with_guid(id.to_owned()),
    None => DocOptions::new(),
  };
  Doc::try_from_binary_v1_with_options(binary, options).map_err(|_| ParseError::InvalidBinary)
}

pub(super) fn load_read_doc(binary: Vec<u8>) -> Result<ReadDoc, ParseError> {
  if is_empty_doc(&binary) {
    return Err(ParseError::InvalidBinary);
  }
  ReadDoc::from_full_update_v1(binary).map_err(|_| ParseError::InvalidBinary)
}

pub(super) fn load_workspace_root(binary: &[u8]) -> Result<ReadDoc, ParseError> {
  match ReadDoc::from_update_v1_with_limits(binary, workspace_root_read_limits()) {
    Ok(doc) => Ok(doc),
    Err(ReadError::ResourceLimit(detail)) => Err(ParseError::ParserError(format!(
      "read resource limit exceeded: {detail}"
    ))),
    Err(ReadError::InvalidUpdate(_) | ReadError::IncompleteSnapshot(_)) => Err(ParseError::InvalidBinary),
  }
}

pub(super) fn load_doc_or_new(binary: &[u8]) -> Result<Doc, ParseError> {
  if is_empty_doc(binary) {
    return Ok(Doc::new());
  }
  load_doc(binary, None)
}

pub(super) fn commit_single_transaction<R>(
  doc: &Doc,
  f: impl FnOnce(&mut TransactionMut<'_>) -> Result<R, ParseError>,
) -> Result<(R, Option<Vec<u8>>), ParseError> {
  let updates = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
  let captured = Arc::clone(&updates);
  let subscription = doc.subscribe(move |event| {
    captured
      .lock()
      .expect("commit capture lock poisoned")
      .push(event.update.clone());
  });
  let outcome = doc.transact_mut(None, |tx| Ok(f(tx)))?;
  drop(subscription);
  let value = outcome?;
  let mut updates = updates.lock().expect("commit capture lock poisoned");
  if updates.len() > 1 {
    return Err(ParseError::ParserError(format!(
      "expected at most one commit event, got {}",
      updates.len()
    )));
  }
  Ok((value, updates.pop()))
}
