mod block_meta;
pub mod builder;
mod create;
mod doc_meta;
mod doc_properties;
mod patch;
mod root_doc;
mod root_meta;

pub use block_meta::BlockWriteContext;
pub(crate) use builder::{build_children, build_detached_block};
pub use create::{build_full_doc, build_full_doc_with_context};
pub use doc_meta::{update_doc_title, update_existing_root_doc_meta_title, update_root_doc_meta_title};
pub use doc_properties::update_doc_properties;
pub(crate) use patch::patch_children_in_tx;
use root_doc::object_doc_id;
pub use root_doc::{add_doc_to_root_doc, build_public_root_doc, migrate_root_doc_pages};
pub use root_meta::{RootPageMeta, RootPageMetaPatch, build_root_meta_update, extract_all_root_meta};
use y_octo::{Any, Doc, Map, Value};

#[cfg(test)]
use super::blocksuite::collect_child_ids;
use super::{
  ParseError,
  block_spec::{BlockFlavour, BlockNode, BlockSpec},
  blocksuite::{build_block_index, find_block_id_by_flavour, get_string},
  doc_loader::{commit_single_transaction, is_empty_doc, load_doc, load_doc_or_new, load_workspace_root},
  schema::{NOTE_FLAVOUR, PAGE_FLAVOUR, PROP_TITLE},
  table_order,
  value::{AnyRead, ArrayRead, MapRead, ValueRead, any_to_string, value_to_string},
};

#[cfg(test)]
#[path = "../tests/write/source_sync.rs"]
mod tests;
