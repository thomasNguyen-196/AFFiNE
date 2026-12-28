use std::collections::{BTreeSet, HashSet, VecDeque};

use thiserror::Error;
use y_octo::{ReadDoc, ReadError, ReadMap, ReadValue};

use crate::BlobRef;

pub const MAX_SOURCE_BINARY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SOURCE_UPDATES: i64 = 10_000;
const MAX_SOURCE_BLOCKS: usize = 100_000;
const MAX_CHILDREN_PER_BLOCK: u64 = 10_000;
const MAX_SOURCE_REFS: usize = 10_000;
const MAX_BLOB_KEY_BYTES: usize = 1_024;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum BlobRefProjectionError {
  #[error("invalid binary")]
  InvalidBinary,
  #[error("client clock gap")]
  ClientClockGap,
  #[error("pending dependency")]
  PendingDependency,
  #[error("document parser does not support the input")]
  Unsupported,
  #[error("blob ref source is too large")]
  SourceTooLarge,
  #[error("blob ref tree is too large")]
  TreeTooLarge,
  #[error("blob ref tree root is invalid")]
  TreeRootInvalid,
  #[error("blob ref tree fanout is too large")]
  TreeFanoutTooLarge,
  #[error("blob ref tree child is invalid")]
  TreeChildInvalid,
  #[error("blob ref key is too large")]
  KeyTooLarge,
  #[error("blob ref count is too large")]
  RefCountTooLarge,
}

pub fn extract_blob_refs(blob: Vec<u8>) -> Result<Vec<BlobRef>, BlobRefProjectionError> {
  if blob.len() > MAX_SOURCE_BINARY_BYTES {
    return Err(BlobRefProjectionError::SourceTooLarge);
  }
  let doc = decode_blob_doc(blob)?;
  let mut refs = Vec::new();
  if let Some(avatar) = doc
    .map("meta")
    .and_then(|meta| string_value(meta, "avatar"))
    .filter(|key| !key.is_empty())
  {
    if avatar.len() > MAX_BLOB_KEY_BYTES {
      return Err(BlobRefProjectionError::KeyTooLarge);
    }
    refs.push(BlobRef {
      blob_key: avatar,
      block_id: "meta".to_string(),
      flavour: "workspace:avatar".to_string(),
    });
  }
  if let Some(blocks) = doc.map("blocks") {
    validate_tree_size(blocks.len() as u64)?;
    for (block_id, value) in blocks.iter() {
      let Some(block) = value.as_map() else {
        continue;
      };
      let Some(flavour) = string_value(block, "sys:flavour") else {
        continue;
      };
      if !matches!(flavour.as_str(), "affine:attachment" | "affine:image") {
        continue;
      }
      let Some(blob_key) = string_value(block, "prop:sourceId") else {
        continue;
      };
      if blob_key.len() > MAX_BLOB_KEY_BYTES {
        return Err(BlobRefProjectionError::KeyTooLarge);
      }
      refs.push(BlobRef {
        blob_key,
        block_id: block_id.to_string(),
        flavour,
      });
      if refs.len() > MAX_SOURCE_REFS {
        return Err(BlobRefProjectionError::RefCountTooLarge);
      }
    }
  }
  Ok(refs)
}

pub fn live_blob_keys(blob: Vec<u8>, workspace_root: bool) -> Result<Vec<Box<str>>, BlobRefProjectionError> {
  if blob.len() > MAX_SOURCE_BINARY_BYTES {
    return Err(BlobRefProjectionError::SourceTooLarge);
  }
  let doc = decode_blob_doc(blob)?;

  let mut keys = BTreeSet::new();
  if workspace_root
    && let Some(meta) = doc.map("meta")
    && let Some(avatar) = string_value(meta, "avatar")
    && !avatar.is_empty()
  {
    insert_key(&mut keys, avatar)?;
  }

  let Some(blocks) = doc.map("blocks") else {
    return Ok(keys.into_iter().map(String::into_boxed_str).collect());
  };
  validate_tree_size(blocks.len() as u64)?;

  let mut roots = Vec::new();
  for value in blocks.values() {
    let Some(block) = value.as_map() else {
      continue;
    };
    if string_value(block, "sys:flavour").as_deref() == Some("affine:page") {
      roots.push(string_value(block, "sys:id").ok_or(BlobRefProjectionError::TreeRootInvalid)?);
    }
  }
  if roots.len() != 1 {
    return Err(BlobRefProjectionError::TreeRootInvalid);
  }

  let root = roots.pop().expect("one page root");
  let mut queue = VecDeque::from([root.clone()]);
  let mut discovered = HashSet::from([root]);
  while let Some(block_id) = queue.pop_front() {
    let Some(block) = blocks.get(&block_id).and_then(|value| value.as_map()) else {
      continue;
    };
    if matches!(
      string_value(block, "sys:flavour").as_deref(),
      Some("affine:attachment" | "affine:image")
    ) && let Some(key) = string_value(block, "prop:sourceId")
    {
      insert_key(&mut keys, key)?;
    }
    if let Some(children) = block.get("sys:children").and_then(|value| value.as_array()) {
      validate_tree_fanout(children.len())?;
      for child in children.iter() {
        let Some(child_id) = child.as_any().and_then(|value| value.as_str()) else {
          return Err(BlobRefProjectionError::TreeChildInvalid);
        };
        if discovered.insert(child_id.to_string()) {
          if discovered.len() > MAX_SOURCE_BLOCKS {
            return Err(BlobRefProjectionError::TreeTooLarge);
          }
          queue.push_back(child_id.to_string());
        }
      }
    }
  }
  Ok(keys.into_iter().map(String::into_boxed_str).collect())
}

fn decode_blob_doc(blob: Vec<u8>) -> Result<ReadDoc, BlobRefProjectionError> {
  ReadDoc::from_full_update_v1(blob).map_err(|error| match error {
    ReadError::IncompleteSnapshot("client clock gap") => BlobRefProjectionError::ClientClockGap,
    ReadError::IncompleteSnapshot(_) => BlobRefProjectionError::PendingDependency,
    ReadError::InvalidUpdate(_) => BlobRefProjectionError::InvalidBinary,
    ReadError::ResourceLimit(_) => BlobRefProjectionError::Unsupported,
  })
}

fn validate_tree_size(count: u64) -> Result<(), BlobRefProjectionError> {
  if count > MAX_SOURCE_BLOCKS as u64 {
    return Err(BlobRefProjectionError::TreeTooLarge);
  }
  Ok(())
}

fn validate_tree_fanout(count: u64) -> Result<(), BlobRefProjectionError> {
  if count > MAX_CHILDREN_PER_BLOCK {
    return Err(BlobRefProjectionError::TreeFanoutTooLarge);
  }
  Ok(())
}

fn insert_key(keys: &mut BTreeSet<String>, key: String) -> Result<(), BlobRefProjectionError> {
  if key.len() > MAX_BLOB_KEY_BYTES {
    return Err(BlobRefProjectionError::KeyTooLarge);
  }
  keys.insert(key);
  if keys.len() > MAX_SOURCE_REFS {
    return Err(BlobRefProjectionError::RefCountTooLarge);
  }
  Ok(())
}

fn string_value(map: ReadMap<'_>, key: &str) -> Option<String> {
  match map.get(key)? {
    ReadValue::Any(value) => value.as_str().map(str::to_string),
    ReadValue::Text(value) => Some(value.to_string()),
    _ => None,
  }
}

#[cfg(test)]
#[path = "tests/blob_refs/tests.rs"]
mod tests;
