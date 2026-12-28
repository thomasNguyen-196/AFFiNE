use std::collections::HashSet;

use y_octo::{Any, Doc, ReadDoc};

use super::{ArrayRead, MapRead, ParseError, ValueRead, WorkspaceRootProjection, any_as_string, any_truthy};
use crate::doc_loader::{is_empty_doc, load_workspace_root};

pub fn project_workspace_root(doc_bin: Vec<u8>, include_trash: bool) -> Result<WorkspaceRootProjection, ParseError> {
  let mut projection = if is_empty_doc(&doc_bin) {
    WorkspaceRootProjection {
      doc_ids: Vec::new(),
      active_doc_ids: Vec::new(),
      complete: true,
    }
  } else {
    let doc = load_workspace_root(&doc_bin)?;
    project_workspace_root_read(&doc)?
  };
  if !include_trash {
    projection.doc_ids.clone_from(&projection.active_doc_ids);
  }
  Ok(projection)
}

pub fn project_workspace_root_doc(doc: &Doc) -> Result<WorkspaceRootProjection, ParseError> {
  let complete = !doc.has_pending_updates();
  if doc.root_has_sequence_content("meta") {
    return Err(ParseError::InvalidRootShape("meta must be a map".into()));
  }
  let meta = if doc.keys().iter().any(|key| key == "meta") {
    Some(
      doc
        .get_map("meta")
        .map_err(|_| ParseError::InvalidRootShape("meta must be a map".into()))?,
    )
  } else {
    None
  };
  project_workspace_root_meta(meta.as_ref(), complete)
}

pub(crate) fn project_workspace_root_read(doc: &ReadDoc) -> Result<WorkspaceRootProjection, ParseError> {
  if doc.array("meta").is_some_and(|array| !array.is_empty()) {
    return Err(ParseError::InvalidRootShape("meta must be a map".into()));
  }
  project_workspace_root_meta(doc.map("meta").as_ref(), !doc.is_incomplete())
}

fn project_workspace_root_meta<M: MapRead>(
  meta: Option<&M>,
  complete: bool,
) -> Result<WorkspaceRootProjection, ParseError> {
  let mut projection = WorkspaceRootProjection {
    doc_ids: Vec::new(),
    active_doc_ids: Vec::new(),
    complete,
  };
  let Some(pages) = meta.and_then(|map| map.get_value("pages")) else {
    return Ok(projection);
  };
  let mut ids = HashSet::new();
  if let Some(pages) = pages.as_array_view() {
    for page in pages.items() {
      let (id, trash) = if let Some(page) = page.as_map_view() {
        let id = page
          .get_value("id")
          .and_then(|id| id.as_any_read().and_then(|id| any_as_string(&id).map(str::to_string)));
        let trash = match page.get_value("trash") {
          Some(value) => match value.as_any_read() {
            Some(trash) => any_truthy(&trash),
            None => true,
          },
          None => false,
        };
        (id, trash)
      } else if let Some(Any::Object(page)) = page.as_any_owned() {
        (
          page.get("id").and_then(any_as_string).map(str::to_string),
          page.get("trash").is_some_and(any_truthy),
        )
      } else {
        return Err(ParseError::InvalidRootShape("page must be a map or object".into()));
      };
      push_page(&mut projection, &mut ids, id, trash)?;
    }
  } else if let Some(Any::Array(pages)) = pages.as_any_owned() {
    for page in pages {
      let Any::Object(page) = page else {
        return Err(ParseError::InvalidRootShape("page must be an object".into()));
      };
      push_page(
        &mut projection,
        &mut ids,
        page.get("id").and_then(any_as_string).map(str::to_string),
        page.get("trash").is_some_and(any_truthy),
      )?;
    }
  } else {
    return Err(ParseError::InvalidRootShape("pages must be an array".into()));
  }
  Ok(projection)
}

fn push_page(
  projection: &mut WorkspaceRootProjection,
  ids: &mut HashSet<String>,
  id: Option<String>,
  trash: bool,
) -> Result<(), ParseError> {
  let id = id
    .filter(|id| !id.is_empty())
    .ok_or_else(|| ParseError::InvalidRootShape("page id must be a nonempty string".into()))?;
  if !ids.insert(id.clone()) {
    return Err(ParseError::InvalidRootShape(format!("duplicate page id: {id}")));
  }
  if !trash {
    projection.active_doc_ids.push(id.clone());
  }
  projection.doc_ids.push(id);
  Ok(())
}

pub fn get_doc_ids_from_binary(doc_bin: Vec<u8>, include_trash: bool) -> Result<Vec<String>, ParseError> {
  project_workspace_root(doc_bin, include_trash).map(|projection| projection.doc_ids)
}
