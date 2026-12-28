use y_octo::{Any, DocOptions, Map};

use super::{ParseError, commit_single_transaction, is_empty_doc, load_doc, value_to_string};

pub fn update_doc_properties(
  existing_binary: &[u8],
  properties_doc_id: &str,
  target_doc_id: &str,
  created_by: Option<&str>,
  updated_by: Option<&str>,
) -> Result<Vec<u8>, ParseError> {
  let doc = if is_empty_doc(existing_binary) {
    DocOptions::new().with_guid(properties_doc_id.to_string()).build()
  } else {
    load_doc(existing_binary, Some(properties_doc_id))?
  };

  let record = doc.get_or_create_map(target_doc_id)?;
  let mut edits = Vec::new();

  if record.get("id").is_none() {
    edits.push(("id".to_string(), Any::String(target_doc_id.to_string())));
  }

  if let Some(created_by) = created_by
    && get_record_string(&record, "createdBy").as_deref() != Some(created_by)
  {
    edits.push(("createdBy".to_string(), Any::String(created_by.to_string())));
  }

  if let Some(updated_by) = updated_by
    && get_record_string(&record, "updatedBy").as_deref() != Some(updated_by)
  {
    edits.push(("updatedBy".to_string(), Any::String(updated_by.to_string())));
  }

  if edits.is_empty() {
    return Ok(Vec::new());
  }

  let ((), update) = commit_single_transaction(&doc, |tx| {
    let mut map = tx.map(&record)?;
    for (key, value) in edits {
      map.insert(key, value)?;
    }
    Ok(())
  })?;
  Ok(update.unwrap_or_default())
}

fn get_record_string(record: &Map, key: &str) -> Option<String> {
  record.get(key).and_then(|value| value_to_string(&value))
}

#[cfg(test)]
#[path = "../tests/write/doc_properties.rs"]
mod tests;
