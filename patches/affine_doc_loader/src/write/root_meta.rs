use serde::{Deserialize, Serialize};
use y_octo::{AHashMap, Any, Array, Doc, Map, Value};

use super::{
  AnyRead, ArrayRead, MapRead, ParseError, ValueRead, any_to_string, commit_single_transaction, get_string,
  is_empty_doc, load_doc_or_new, load_workspace_root, object_doc_id, value_to_string,
};

const DEFAULT_DOC_TITLE: &str = "Untitled";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootPageMeta {
  pub id: String,
  pub title: Option<String>,
  pub create_date: Option<i64>,
  pub trash: Option<bool>,
  pub trash_date: Option<i64>,
  pub favorite: Option<bool>,
  pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootPageMetaPatch {
  pub title: Option<String>,
  pub create_date: Option<i64>,
  pub trash: Option<bool>,
  pub trash_date: Option<i64>,
  pub favorite: Option<bool>,
  pub tags: Option<Vec<String>>,
  pub updated_date: Option<i64>,
}

pub fn extract_all_root_meta(root_binary: &[u8]) -> Result<Vec<RootPageMeta>, ParseError> {
  if is_empty_doc(root_binary) {
    return Ok(Vec::new());
  }
  let doc = load_workspace_root(root_binary)?;
  let Some(meta) = doc.map("meta") else {
    return Ok(Vec::new());
  };
  if meta.is_empty() && doc.array("meta").is_some_and(|array| !array.is_empty()) {
    return Ok(Vec::new());
  }
  Ok(extract_root_meta_from_map(&meta))
}

pub fn build_root_meta_update(
  root_binary: &[u8],
  doc_id: &str,
  patch: &RootPageMetaPatch,
) -> Result<Option<Vec<u8>>, ParseError> {
  let doc = load_doc_or_new(root_binary)?;
  if doc.root_has_sequence_content("meta") {
    return Err(ParseError::InvalidRootShape("meta must be a map".into()));
  }
  let meta = doc.get_or_create_map("meta")?;
  let normalized_tags = patch.tags.as_deref().map(normalize_tags);

  match meta.get("pages") {
    Some(Value::Array(pages)) => {
      let mut matched_map = None;
      for entry in pages.iter() {
        match entry {
          Value::Map(page) => {
            if matched_map.is_none() && get_string(&page, "id").as_deref() == Some(doc_id) {
              matched_map = Some(page);
            }
          }
          Value::Any(Any::Object(object)) => {
            if object_doc_id(&object) == Some(doc_id) {
              return Err(ParseError::InvalidRootShape(
                "legacy root page object requires migrate_root_doc_pages before write".into(),
              ));
            }
          }
          _ => return Err(ParseError::InvalidRootShape("page must be a map or object".into())),
        }
      }

      if let Some(page) = matched_map {
        return apply_map_patch(&doc, &page, patch, normalized_tags.as_deref());
      }

      let new_page = build_new_page_map(&doc, doc_id, patch, normalized_tags.as_deref())?;
      let ((), update) = commit_single_transaction(&doc, |tx| {
        tx.array(&pages)?.push(Value::Map(new_page))?;
        Ok(())
      })?;
      Ok(update)
    }
    Some(Value::Any(Any::Array(_))) => Err(ParseError::InvalidRootShape(
      "legacy root pages Any::Array requires migrate_root_doc_pages before write".into(),
    )),
    None => {
      let mut pages = doc.create_array()?;
      let new_page = build_new_page_map(&doc, doc_id, patch, normalized_tags.as_deref())?;
      pages.push(Value::Map(new_page))?;
      let ((), update) = commit_single_transaction(&doc, |tx| {
        tx.map(&meta)?.insert("pages".to_string(), Value::Array(pages))?;
        Ok(())
      })?;
      Ok(update)
    }
    _ => Err(ParseError::InvalidRootShape("pages must be an array".into())),
  }
}

fn apply_map_patch(
  doc: &Doc,
  page: &Map,
  patch: &RootPageMetaPatch,
  normalized_tags: Option<&[String]>,
) -> Result<Option<Vec<u8>>, ParseError> {
  let edits = plan_map_patch(doc, page, patch, normalized_tags)?;
  if edits.is_empty() {
    return Ok(None);
  }
  let ((), update) = commit_single_transaction(doc, |tx| {
    let mut map = tx.map(page)?;
    for (key, value) in edits {
      map.insert(key, value)?;
    }
    Ok(())
  })?;
  Ok(update)
}

fn extract_root_meta_from_map<M: MapRead>(meta: &M) -> Vec<RootPageMeta> {
  let Some(pages) = meta.get_value("pages") else {
    return Vec::new();
  };

  let mut result = Vec::new();
  if let Some(pages) = pages.as_array_view() {
    for entry in pages.items() {
      if let Some(page_map) = entry.as_map_view() {
        if let Some(page_meta) = extract_meta_from_page_map(&page_map) {
          result.push(page_meta);
        }
      } else if let Some(Any::Object(object)) = entry.as_any_owned()
        && let Some(page_meta) = extract_meta_from_object(&object)
      {
        result.push(page_meta);
      }
    }
  } else if let Some(Any::Array(entries)) = pages.as_any_owned() {
    for entry in entries {
      if let Any::Object(object) = entry
        && let Some(page_meta) = extract_meta_from_object(&object)
      {
        result.push(page_meta);
      }
    }
  }
  result
}

fn extract_meta_from_page_map<M: MapRead>(page: &M) -> Option<RootPageMeta> {
  let id = get_string(page, "id").filter(|id| !id.is_empty())?;
  let tags = page.get_value("tags").and_then(|value| extract_tags_from_value(&value));
  Some(RootPageMeta {
    id,
    title: get_string(page, "title"),
    create_date: page
      .get_value("createDate")
      .and_then(|value| value.as_any_read().and_then(|any| any.as_i64())),
    trash: page
      .get_value("trash")
      .and_then(|value| extract_bool_from_value(&value)),
    trash_date: page
      .get_value("trashDate")
      .and_then(|value| value.as_any_read().and_then(|any| any.as_i64())),
    favorite: page
      .get_value("favorite")
      .and_then(|value| extract_bool_from_value(&value)),
    tags,
  })
}

fn extract_bool_from_value(value: &impl ValueRead) -> Option<bool> {
  if let Some(any) = value.as_any_owned() {
    return any_to_bool(&any);
  }
  if value.as_array_view().is_some() || value.as_map_view().is_some() {
    return Some(true);
  }
  None
}

fn extract_meta_from_object(object: &AHashMap<String, Any>) -> Option<RootPageMeta> {
  let id = object.get("id").and_then(any_to_string).filter(|id| !id.is_empty())?;
  let tags = object.get("tags").and_then(extract_tags_from_any);
  Some(RootPageMeta {
    id,
    title: object.get("title").and_then(any_to_string),
    create_date: object.get("createDate").and_then(|any| any.as_i64()),
    trash: object.get("trash").and_then(any_to_bool),
    trash_date: object.get("trashDate").and_then(|any| any.as_i64()),
    favorite: object.get("favorite").and_then(any_to_bool),
    tags,
  })
}

fn extract_tags_from_value(value: &impl ValueRead) -> Option<Vec<String>> {
  if let Some(array) = value.as_array_view() {
    return Some(array.items().filter_map(|item| value_to_string(&item)).collect());
  }
  value.as_any_owned().and_then(|any| extract_tags_from_any(&any))
}

fn extract_tags_from_any(value: &Any) -> Option<Vec<String>> {
  match value {
    Any::Array(values) => Some(values.iter().filter_map(any_to_string).collect()),
    Any::String(value) => Some(parse_tags(value)),
    _ => None,
  }
}

fn parse_tags(value: &str) -> Vec<String> {
  let trimmed = value.trim();
  let inner = trimmed
    .strip_prefix('[')
    .and_then(|rest| rest.strip_suffix(']'))
    .unwrap_or(trimmed);
  inner
    .split(',')
    .map(normalize_scalar)
    .filter(|value| !value.is_empty())
    .collect()
}

fn normalize_scalar(value: &str) -> String {
  let value = value.trim();
  if let Some(inner) = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')) {
    let mut normalized = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
      if ch != '\\' {
        normalized.push(ch);
        continue;
      }
      match chars.next() {
        Some('n') => normalized.push('\n'),
        Some('r') => normalized.push('\r'),
        Some('t') => normalized.push('\t'),
        Some('"') => normalized.push('"'),
        Some('\\') => normalized.push('\\'),
        Some(other) => {
          normalized.push('\\');
          normalized.push(other);
        }
        None => normalized.push('\\'),
      }
    }
    return normalized;
  }
  if let Some(inner) = value.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')) {
    return inner.replace("''", "'");
  }
  value.to_string()
}

fn any_to_bool(value: &Any) -> Option<bool> {
  match value {
    Any::True => Some(true),
    Any::False => Some(false),
    Any::Integer(value) => Some(*value != 0),
    Any::BigInt64(value) => Some(*value != 0),
    Any::Float32(value) => Some(value.0 != 0.0),
    Any::Float64(value) => Some(value.0 != 0.0),
    Any::String(value) => match value.trim().to_ascii_lowercase().as_str() {
      "true" | "1" | "yes" => Some(true),
      "false" | "0" | "no" => Some(false),
      _ => None,
    },
    Any::Null | Any::Undefined => None,
    Any::Array(_) | Any::Object(_) | Any::Binary(_) => Some(true),
  }
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
  tags
    .iter()
    .map(|tag| tag.trim())
    .filter(|tag| !tag.is_empty())
    .map(str::to_string)
    .collect()
}

fn build_tags_array(doc: &Doc, tags: &[String]) -> Result<Array, ParseError> {
  let mut array = doc.create_array()?;
  for tag in tags {
    array.push(Any::String(tag.clone()))?;
  }
  Ok(array)
}

fn plan_map_patch(
  doc: &Doc,
  page: &Map,
  patch: &RootPageMetaPatch,
  normalized_tags: Option<&[String]>,
) -> Result<Vec<(String, Value)>, ParseError> {
  let mut edits = Vec::new();
  let current = extract_meta_from_page_map(page);
  let current_ref = current.as_ref();

  if let Some(title) = patch.title.as_deref()
    && current_ref.and_then(|m| m.title.as_deref()) != Some(title)
  {
    edits.push(("title".to_string(), Value::Any(Any::String(title.to_string()))));
  }
  if let Some(create_date) = patch.create_date
    && current_ref.and_then(|m| m.create_date) != Some(create_date)
  {
    edits.push((
      "createDate".to_string(),
      Value::Any(Any::Float64((create_date as f64).into())),
    ));
  }
  if let Some(trash) = patch.trash
    && current_ref.and_then(|m| m.trash) != Some(trash)
  {
    edits.push((
      "trash".to_string(),
      Value::Any(if trash { Any::True } else { Any::False }),
    ));
  }
  if let Some(trash_date) = patch.trash_date
    && current_ref.and_then(|m| m.trash_date) != Some(trash_date)
  {
    edits.push((
      "trashDate".to_string(),
      Value::Any(Any::Float64((trash_date as f64).into())),
    ));
  }
  if let Some(favorite) = patch.favorite
    && current_ref.and_then(|m| m.favorite) != Some(favorite)
  {
    edits.push((
      "favorite".to_string(),
      Value::Any(if favorite { Any::True } else { Any::False }),
    ));
  }
  if let Some(tags) = normalized_tags
    && current_ref.and_then(|m| m.tags.as_deref()) != Some(tags)
  {
    edits.push(("tags".to_string(), Value::Array(build_tags_array(doc, tags)?)));
  }
  if let Some(updated_date) = patch.updated_date
    && page
      .get("updatedDate")
      .and_then(|v| v.to_any())
      .and_then(|a| a.as_i64())
      != Some(updated_date)
  {
    edits.push((
      "updatedDate".to_string(),
      Value::Any(Any::Float64((updated_date as f64).into())),
    ));
  }

  Ok(edits)
}

fn build_new_page_map(
  doc: &Doc,
  doc_id: &str,
  patch: &RootPageMetaPatch,
  normalized_tags: Option<&[String]>,
) -> Result<Map, ParseError> {
  let mut map = doc.create_map()?;
  map.insert("id".to_string(), Any::String(doc_id.to_string()))?;
  map.insert(
    "title".to_string(),
    Any::String(patch.title.as_deref().unwrap_or(DEFAULT_DOC_TITLE).to_string()),
  )?;
  let create_date = patch.create_date.unwrap_or_else(|| {
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map(|duration| duration.as_millis() as i64)
      .unwrap_or(0)
  });
  map.insert("createDate".to_string(), Any::Float64((create_date as f64).into()))?;
  let tags = build_tags_array(doc, normalized_tags.unwrap_or_default())?;
  map.insert("tags".to_string(), Value::Array(tags))?;
  if let Some(trash) = patch.trash {
    map.insert("trash".to_string(), if trash { Any::True } else { Any::False })?;
  }
  if let Some(trash_date) = patch.trash_date {
    map.insert("trashDate".to_string(), Any::Float64((trash_date as f64).into()))?;
  }
  if let Some(favorite) = patch.favorite {
    map.insert("favorite".to_string(), if favorite { Any::True } else { Any::False })?;
  }
  if let Some(updated_date) = patch.updated_date {
    map.insert("updatedDate".to_string(), Any::Float64((updated_date as f64).into()))?;
  }
  Ok(map)
}
