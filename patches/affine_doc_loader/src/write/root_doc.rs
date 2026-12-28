use std::collections::{BTreeMap, HashSet};

use y_octo::{AHashMap, Array};

use super::*;

const DEFAULT_DOC_TITLE: &str = "Untitled";
const SIMPLE_PAGE_META_KEYS: &[&str] = &[
  "id",
  "title",
  "createDate",
  "updatedDate",
  "trash",
  "trashDate",
  "headerImage",
];

pub(super) fn object_doc_id(object: &AHashMap<String, Any>) -> Option<&str> {
  match object.get("id") {
    Some(Any::String(id)) => Some(id.as_str()),
    _ => None,
  }
}

pub(super) fn any_to_value(doc: &Doc, any: Any) -> Result<Value, ParseError> {
  match any {
    Any::Array(values) => {
      let mut array = doc.create_array()?;
      for value in values {
        array.push(any_to_value(doc, value)?)?;
      }
      Ok(Value::Array(array))
    }
    Any::Object(values) => {
      let ordered: BTreeMap<String, Any> = values.into_iter().collect();
      let mut map = doc.create_map()?;
      for (key, value) in ordered {
        map.insert(key, any_to_value(doc, value)?)?;
      }
      Ok(Value::Map(map))
    }
    _ => Ok(Value::Any(any)),
  }
}

/// Explicitly migrates legacy `meta.pages` entries (`Any::Array` or
/// `Any::Object` elements inside `Y.Array`) into native `Y.Array<Y.Map>`
/// entries in a single write transaction.
///
/// # Coordination Contract
/// - Must be called only by a single coordinated migration authority (for
///   example, a server binding the migration to a workspace revision and
///   committing once via CAS) on a complete authoritative snapshot. Calling
///   this function again on an already-migrated snapshot is idempotent and
///   returns `Ok(None)`; replaying the same generated migration update is also
///   safe and idempotent.
/// - Normal write entrypoints (`add_doc_to_root_doc`, `build_root_meta_update`,
///   `update_root_doc_meta_title`) must never call this function automatically
///   without coordination when they receive `ParseError::InvalidRootShape`.
/// - Inherent one-time boundary: if an offline client permanently deletes a
///   legacy `Any::Object` page concurrently with this one-time migration
///   window, that page may reappear once when the migration replaces the legacy
///   `Any::Object` with a `Y.Map`.
pub fn migrate_root_doc_pages(root_doc_bin: &[u8]) -> Result<Option<Vec<u8>>, ParseError> {
  if is_empty_doc(root_doc_bin) {
    return Ok(None);
  }
  let doc = load_doc(root_doc_bin, None)?;
  let projection = crate::project_workspace_root_doc(&doc)?;
  if !projection.complete {
    return Err(ParseError::InvalidRootShape(
      "cannot migrate incomplete root doc snapshot with pending updates".into(),
    ));
  }
  if !doc.keys().iter().any(|key| key == "meta") {
    return Ok(None);
  }
  let meta = doc.get_map("meta")?;

  match meta.get("pages") {
    None => Ok(None),
    Some(Value::Array(pages)) => {
      let legacy_entries: Vec<(usize, AHashMap<String, Any>)> = pages
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
          Value::Any(Any::Object(object)) => Some((index, *object)),
          _ => None,
        })
        .collect();
      if legacy_entries.is_empty() {
        return Ok(None);
      }

      let mut replacements = Vec::with_capacity(legacy_entries.len());
      for (index, object) in legacy_entries {
        replacements.push((index, any_to_value(&doc, Any::Object(Box::new(object)))?));
      }

      let ((), update) = commit_single_transaction(&doc, |tx| {
        let mut pages_tx = tx.array(&pages)?;
        for (index, value) in replacements.into_iter().rev() {
          let idx = index as u64;
          pages_tx.insert(idx, value)?;
          pages_tx.remove(idx + 1, 1)?;
        }
        Ok(())
      })?;
      Ok(update)
    }
    Some(Value::Any(Any::Array(entries))) => {
      let mut new_pages = doc.create_array()?;
      for entry in entries {
        new_pages.push(any_to_value(&doc, entry)?)?;
      }
      let ((), update) = commit_single_transaction(&doc, |tx| {
        tx.map(&meta)?.insert("pages".to_string(), Value::Array(new_pages))?;
        Ok(())
      })?;
      Ok(update)
    }
    _ => Err(ParseError::InvalidRootShape("pages must be an array".into())),
  }
}

pub fn add_doc_to_root_doc(root_doc_bin: Vec<u8>, doc_id: &str, title: Option<&str>) -> Result<Vec<u8>, ParseError> {
  let doc = load_doc_or_new(&root_doc_bin)?;
  if doc.root_has_sequence_content("meta") {
    return Err(ParseError::InvalidRootShape("meta must be a map".into()));
  }
  let meta = doc.get_or_create_map("meta")?;

  let update = match meta.get("pages") {
    Some(Value::Array(pages)) => {
      let mut exists = false;
      for value in pages.iter() {
        match value {
          Value::Map(page) => {
            if get_string(&page, "id").as_deref() == Some(doc_id) {
              exists = true;
            }
          }
          Value::Any(Any::Object(object)) => {
            if object_doc_id(&object) == Some(doc_id) {
              exists = true;
            }
          }
          _ => return Err(ParseError::InvalidRootShape("page must be a map or object".into())),
        }
      }
      if exists {
        return Ok(vec![0, 0]);
      }
      let page = build_page_stub(&doc, doc_id, title)?;
      let ((), update) = commit_single_transaction(&doc, |tx| {
        tx.array(&pages)?.push(Value::Map(page))?;
        Ok(())
      })?;
      update
    }
    Some(Value::Any(Any::Array(_))) => {
      return Err(ParseError::InvalidRootShape(
        "legacy root pages Any::Array requires migrate_root_doc_pages before write".into(),
      ));
    }
    None => {
      let mut pages = doc.create_array()?;
      let page = build_page_stub(&doc, doc_id, title)?;
      pages.push(Value::Map(page))?;
      let ((), update) = commit_single_transaction(&doc, |tx| {
        tx.map(&meta)?.insert("pages".to_string(), Value::Array(pages))?;
        Ok(())
      })?;
      update
    }
    _ => return Err(ParseError::InvalidRootShape("pages must be an array".into())),
  };

  Ok(update.unwrap_or_else(|| vec![0, 0]))
}

fn build_page_stub(doc: &Doc, doc_id: &str, title: Option<&str>) -> Result<Map, ParseError> {
  let mut inserted_page = doc.create_map()?;
  inserted_page.insert("id".to_string(), Any::String(doc_id.to_string()))?;
  inserted_page.insert(
    "title".to_string(),
    Any::String(title.unwrap_or(DEFAULT_DOC_TITLE).to_string()),
  )?;

  let timestamp = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_millis() as i64)
    .unwrap_or(0);
  inserted_page.insert("createDate".to_string(), Any::Float64((timestamp as f64).into()))?;

  let tags = doc.create_array()?;
  inserted_page.insert("tags".to_string(), Value::Array(tags))?;
  Ok(inserted_page)
}

fn insert_page_stub(doc: &Doc, pages: &mut Array, doc_id: &str, title: Option<&str>) -> Result<(), ParseError> {
  let inserted_page = build_page_stub(doc, doc_id, title)?;
  pages.push(Value::Map(inserted_page))?;
  Ok(())
}

fn insert_simple_array(doc: &Doc, values: &[Any]) -> Result<Value, ParseError> {
  let mut array = doc.create_array()?;
  for value in values {
    match value {
      Any::Array(_) | Any::Object(_) => continue,
      _ => array.push(Value::Any(value.clone()))?,
    }
  }
  Ok(Value::Array(array))
}

fn insert_page_from_any(doc: &Doc, pages: &mut Array, page: Any) -> Result<Option<String>, ParseError> {
  let Any::Object(page) = page else {
    return Ok(None);
  };

  let Some(page_id) = page.get("id").and_then(|value| match value {
    Any::String(value) => Some(value.clone()),
    _ => None,
  }) else {
    return Ok(None);
  };

  let mut inserted_page = doc.create_map()?;
  pages.push(Value::Map(inserted_page.clone()))?;

  for key in SIMPLE_PAGE_META_KEYS {
    let Some(value) = page.get(*key) else {
      continue;
    };
    match value {
      Any::Array(values) => {
        inserted_page.insert((*key).to_string(), insert_simple_array(doc, values)?)?;
      }
      Any::Object(_) => continue,
      _ => {
        inserted_page.insert((*key).to_string(), Value::Any(value.clone()))?;
      }
    }
  }

  if let Some(Any::Array(tags)) = page.get("tags") {
    inserted_page.insert("tags".to_string(), insert_simple_array(doc, tags)?)?;
  }

  Ok(Some(page_id))
}

fn copy_simple_yarray(doc: &Doc, values: &Array) -> Result<Value, ParseError> {
  let mut array = doc.create_array()?;
  for value in values.iter() {
    if let Value::Any(any) = value {
      match any {
        Any::Array(_) | Any::Object(_) => continue,
        _ => array.push(Value::Any(any))?,
      }
    }
  }
  Ok(Value::Array(array))
}

fn insert_page_from_map(doc: &Doc, pages: &mut Array, page: &Map) -> Result<Option<String>, ParseError> {
  let Some(Value::Any(Any::String(page_id))) = page.get("id") else {
    return Ok(None);
  };

  let mut inserted_page = doc.create_map()?;
  pages.push(Value::Map(inserted_page.clone()))?;

  for &key in SIMPLE_PAGE_META_KEYS {
    let Some(value) = page.get(key) else {
      continue;
    };
    match value {
      Value::Any(Any::Array(values)) => {
        inserted_page.insert(key.to_string(), insert_simple_array(doc, &values)?)?;
      }
      Value::Array(values) => {
        inserted_page.insert(key.to_string(), copy_simple_yarray(doc, &values)?)?;
      }
      Value::Any(Any::Object(_)) | Value::Map(_) => continue,
      Value::Any(scalar) => {
        inserted_page.insert(key.to_string(), Value::Any(scalar))?;
      }
      _ => continue,
    }
  }

  match page.get("tags") {
    Some(Value::Any(Any::Array(tags))) => {
      inserted_page.insert("tags".to_string(), insert_simple_array(doc, &tags)?)?;
    }
    Some(Value::Array(tags)) => {
      inserted_page.insert("tags".to_string(), copy_simple_yarray(doc, &tags)?)?;
    }
    _ => {}
  }

  Ok(Some(page_id))
}

pub fn build_public_root_doc(root_doc_bin: &[u8], doc_metas: &[(&str, Option<&str>)]) -> Result<Vec<u8>, ParseError> {
  let source = load_doc_or_new(root_doc_bin)?;
  let public_doc_ids = doc_metas
    .iter()
    .map(|(doc_id, _title)| (*doc_id).to_string())
    .collect::<HashSet<_>>();

  let doc = Doc::default();
  let mut meta = doc.get_or_create_map("meta")?;
  let mut pages = doc.create_array()?;
  meta.insert("pages".to_string(), Value::Array(pages.clone()))?;
  let mut copied = HashSet::new();

  if let Ok(source_meta) = source.get_map("meta") {
    let source_pages_value = source_meta.get("pages");

    if let Some(source_pages) = source_pages_value.as_ref().and_then(|value| value.to_array()) {
      for page_val in source_pages.iter() {
        match page_val {
          Value::Map(page) => {
            if !matches!(page.get("id"), Some(Value::Any(Any::String(ref id))) if public_doc_ids.contains(id)) {
              continue;
            }
            if let Some(inserted_page_id) = insert_page_from_map(&doc, &mut pages, &page)? {
              copied.insert(inserted_page_id);
            }
          }
          Value::Any(entry @ Any::Object(_)) => {
            let Any::Object(ref page) = entry else {
              unreachable!();
            };
            let Some(page_id) = object_doc_id(page) else {
              continue;
            };
            if !public_doc_ids.contains(page_id) {
              continue;
            }
            if let Some(inserted_page_id) = insert_page_from_any(&doc, &mut pages, entry)? {
              copied.insert(inserted_page_id);
            }
          }
          _ => {}
        }
      }
    } else if let Some(Any::Array(entries)) = source_pages_value.and_then(|value| value.to_any()) {
      for entry in entries {
        let Any::Object(page) = entry.clone() else {
          continue;
        };
        let Some(Any::String(page_id)) = page.get("id") else {
          continue;
        };
        if !public_doc_ids.contains(page_id) {
          continue;
        }

        if let Some(inserted_page_id) = insert_page_from_any(&doc, &mut pages, entry)? {
          copied.insert(inserted_page_id);
        }
      }
    }
  }

  for (doc_id, title) in doc_metas {
    if copied.contains(*doc_id) {
      continue;
    }
    insert_page_stub(&doc, &mut pages, doc_id, *title)?;
  }

  Ok(doc.encode_update_v1()?)
}

#[cfg(test)]
#[path = "../tests/write/root_doc.rs"]
mod tests;
