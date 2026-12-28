use super::{
  builder::{build_text, text_ops_from_plain},
  root_meta::{RootPageMetaPatch, build_root_meta_update},
  *,
};

pub fn update_doc_title(existing_binary: &[u8], doc_id: &str, title: &str) -> Result<Vec<u8>, ParseError> {
  let doc = load_doc(existing_binary, Some(doc_id))?;

  let blocks_map = doc.get_map("blocks")?;
  if blocks_map.is_empty() {
    return Err(ParseError::ParserError("blocks map is empty".into()));
  }

  let page_block = find_page_block(&blocks_map)?;
  let current = get_string(&page_block, PROP_TITLE).unwrap_or_default();
  if current == title {
    return Ok(vec![0, 0]);
  }

  let title_text = build_text(&doc, &text_ops_from_plain(title))?;
  let ((), update) = commit_single_transaction(&doc, |tx| {
    tx.map(&page_block)?
      .insert(PROP_TITLE.to_string(), Value::Text(title_text))?;
    Ok(())
  })?;
  Ok(update.unwrap_or_else(|| vec![0, 0]))
}

pub fn update_root_doc_meta_title(root_doc_bin: &[u8], doc_id: &str, title: &str) -> Result<Vec<u8>, ParseError> {
  build_root_meta_update(
    root_doc_bin,
    doc_id,
    &RootPageMetaPatch {
      title: Some(title.to_string()),
      ..Default::default()
    },
  )
  .map(|opt| opt.unwrap_or_else(|| vec![0, 0]))
}

pub fn update_existing_root_doc_meta_title(
  root_doc_bin: &[u8],
  doc_id: &str,
  title: &str,
) -> Result<Option<Vec<u8>>, ParseError> {
  if is_empty_doc(root_doc_bin) {
    return Ok(None);
  }
  let doc = load_doc(root_doc_bin, None)?;
  if doc.root_has_sequence_content("meta") {
    return Ok(None);
  }
  let Ok(meta) = doc.get_map("meta") else {
    return Ok(None);
  };
  let spaces = doc.get_map("spaces").ok();
  let Some(Value::Array(pages)) = meta.get("pages") else {
    return Ok(None);
  };

  for entry in pages.iter() {
    let Value::Map(page) = entry else {
      continue;
    };
    let Some(page_id) = get_string(&page, "id") else {
      continue;
    };
    if !matches_existing_doc_id(&page_id, spaces.as_ref(), doc_id) {
      continue;
    }
    if get_string(&page, "title").as_deref() == Some(title) {
      return Ok(None);
    }
    let ((), update) = commit_single_transaction(&doc, |tx| {
      tx.map(&page)?
        .insert("title".to_string(), Any::String(title.to_string()))?;
      Ok(())
    })?;
    return Ok(update);
  }
  Ok(None)
}

fn matches_existing_doc_id(page_id: &str, spaces: Option<&Map>, doc_id: &str) -> bool {
  if page_id == doc_id {
    return true;
  }
  spaces
    .and_then(|spaces| spaces.get(page_id))
    .is_some_and(|value| matches!(value, Value::Doc(subdoc) if subdoc.guid() == doc_id))
}

fn find_page_block(blocks_map: &Map) -> Result<Map, ParseError> {
  let index = build_block_index(blocks_map)?;
  let page_id = find_block_id_by_flavour(&index.block_pool, PAGE_FLAVOUR)
    .ok_or_else(|| ParseError::ParserError("page block not found".into()))?;
  blocks_map
    .get(&page_id)
    .and_then(|value| value.to_map())
    .ok_or_else(|| ParseError::ParserError("page block not found".into()))
}

#[cfg(test)]
#[path = "../tests/write/doc_meta.rs"]
mod tests;
