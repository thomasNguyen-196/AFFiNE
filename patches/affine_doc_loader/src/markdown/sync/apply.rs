use affine_merge::TextPlan;
use y_octo::TypeIdentity;

use super::{
  Any, Array, BTreeMap, BlockWriteContext, EDITABLE_MARKS, HashMap, HashSet, Map, MergeError, NodeId, ObservedValue,
  ParseError, ProjectedNode, SourceNode, State, Text, TextMerge, TreePlan, Value, WorkBudget, build_children,
  build_detached_block, collect_child_ids, commit_single_transaction, failure, flatten, flatten_source, get_string,
  merge_properties, merge_text, observe, patch_children_in_tx, semantic_equal,
};

pub(super) struct ExecutionOutput {
  pub ids: HashMap<NodeId, String>,
  pub delta: Option<Vec<u8>>,
}

struct PlannedBlockEdit {
  id: String,
  block: Map,
  prop_changes: BTreeMap<String, Option<Any>>,
  text_edit: Option<(Text, TypeIdentity, TextPlan)>,
}

enum PlannedChildrenEdit {
  Replace {
    block: Map,
    array: Array,
  },
  Patch {
    array: Array,
    current: Vec<String>,
    target: Vec<String>,
  },
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute(
  baseline: &State,
  current: &State,
  before: &[ProjectedNode],
  incoming: &[ProjectedNode],
  source: &[SourceNode],
  plan: &TreePlan,
  context: Option<&BlockWriteContext<'_>>,
  budget: &mut WorkBudget,
) -> Result<ExecutionOutput, ParseError> {
  let mut old_nodes = Vec::new();
  flatten(before, &mut old_nodes);
  let old: HashMap<_, _> = old_nodes.iter().map(|n| (n.id.as_deref().unwrap(), *n)).collect();
  let mut targets = Vec::new();
  flatten(incoming, &mut targets);
  let mut source_nodes = Vec::new();
  flatten_source(source, &mut source_nodes);
  let snapshots = snapshot_blocks(&current.pool, budget)?;
  let mut allowed: HashMap<String, HashSet<String>> = HashMap::new();
  let mut ids = HashMap::new();
  let blocks = current.doc.get_map("blocks")?;
  let live: HashSet<_> = plan.children().values().flatten().cloned().collect();

  // Pre-assign IDs for all live nodes so new blocks can embed their final
  // sys:children detached.
  for id in plan.source_ids() {
    match id {
      NodeId::Existing(existing) => {
        ids.insert(NodeId::Existing(existing.clone()), existing.clone());
      }
      NodeId::New(_) if live.contains(id) => {
        ids.insert(id.clone(), nanoid::nanoid!());
      }
      NodeId::New(_) => {}
    }
  }

  let mut new_block_children: HashMap<String, Vec<String>> = HashMap::new();
  let mut children_edits = Vec::new();
  for (parent, children) in plan.children() {
    let resolved_children = children
      .iter()
      .map(|id| match id {
        NodeId::Existing(id) => id.clone(),
        NodeId::New(_) => ids[id].clone(),
      })
      .collect::<Vec<_>>();
    match parent {
      Some(NodeId::New(_)) => {
        let parent_id = ids[parent.as_ref().unwrap()].clone();
        new_block_children.insert(parent_id, resolved_children);
      }
      Some(NodeId::Existing(parent_id)) => {
        if old.get(parent_id.as_str()).is_some_and(|n| n.opaque.is_some()) {
          continue;
        }
        let block = blocks
          .get(parent_id)
          .and_then(|v| v.to_map())
          .ok_or(ParseError::InvalidBinary)?;
        let current_children = collect_child_ids(&block);
        if current_children != resolved_children {
          children_edits.push(plan_children_edit(
            &current.doc,
            block,
            current_children,
            resolved_children,
          )?);
          allowed
            .entry(parent_id.clone())
            .or_default()
            .insert("sys:children".into());
        }
      }
      None => {
        let parent_id = current.scope.clone();
        if old.get(parent_id.as_str()).is_some_and(|n| n.opaque.is_some()) {
          continue;
        }
        let block = blocks
          .get(&parent_id)
          .and_then(|v| v.to_map())
          .ok_or(ParseError::InvalidBinary)?;
        let current_children = collect_child_ids(&block);
        if current_children != resolved_children {
          children_edits.push(plan_children_edit(
            &current.doc,
            block,
            current_children,
            resolved_children,
          )?);
          allowed.entry(parent_id).or_default().insert("sys:children".into());
        }
      }
    }
  }

  let mut new_blocks = Vec::new();
  let mut block_edits = Vec::new();
  for (index, id) in plan.source_ids().iter().enumerate() {
    if !live.contains(id) {
      if let NodeId::Existing(id) = id
        && !semantic_equal(old[id.as_str()], targets[index])
      {
        return Err(failure(id, "blocks", MergeError::ConcurrentEdit));
      }
      continue;
    }
    match id {
      NodeId::New(_) => {
        let spec = source_nodes[index]
          .spec
          .as_ref()
          .ok_or_else(|| failure("", "opaque", MergeError::InvalidProjection))?;
        let block_id = ids[id].clone();
        let children = new_block_children.remove(&block_id).unwrap_or_default();
        let detached = build_detached_block(&current.doc, &block_id, spec, &children, context)?;
        new_blocks.push((block_id, detached));
      }
      NodeId::Existing(id) => {
        let previous = old
          .get(id.as_str())
          .ok_or_else(|| failure(id, "identity", MergeError::InvalidProjection))?;
        let target = targets[index];
        let base = &baseline.pool[id];
        let block = current
          .pool
          .get(id)
          .cloned()
          .ok_or_else(|| failure(id, "blocks", MergeError::ConcurrentEdit))?;
        if previous.opaque.is_some() {
          if previous.opaque != target.opaque {
            return Err(failure(id, "opaque", MergeError::ConcurrentEdit));
          }
          continue;
        }
        if previous.properties == target.properties && previous.text == target.text {
          continue;
        }
        if base.identity()? != block.identity()? {
          return Err(failure(id, "blocks", MergeError::InsufficientEvidence));
        }
        if get_string(base, "sys:flavour") != get_string(&block, "sys:flavour") {
          return Err(failure(id, "sys:flavour", MergeError::ConcurrentEdit));
        }
        let base_values = scalar_properties(base);
        let current_values = scalar_properties(&block);
        let changes = merge_properties(&base_values, &current_values, &previous.properties, &target.properties)
          .map_err(|e| failure(id, "properties", e))?;
        validate_dependencies(id, &target.kind, &base_values, &current_values, &changes)?;
        for key in changes.keys() {
          allowed.entry(id.clone()).or_default().insert(key.clone());
        }
        let mut text_edit = None;
        if previous.text != target.text {
          let base_text = base
            .get("prop:text")
            .and_then(|v| v.to_text())
            .ok_or_else(|| failure(id, "prop:text", MergeError::InvalidProjection))?;
          let text = block
            .get("prop:text")
            .and_then(|v| v.to_text())
            .ok_or_else(|| failure(id, "prop:text", MergeError::ConcurrentEdit))?;
          let text_plan = merge_text(
            TextMerge {
              baseline: &base_text,
              current: &text,
              source_before: &previous.text,
              source_after: &target.text,
              editable_marks: EDITABLE_MARKS,
            },
            budget,
          )
          .map_err(|e| failure(id, "prop:text", e))?;
          if !text_plan.is_empty() {
            let text_identity = text.identity().map_err(|e| failure(id, "prop:text", e.into()))?;
            text_edit = Some((text, text_identity, text_plan));
            allowed.entry(id.clone()).or_default().insert("prop:text".into());
          }
        }
        if !changes.is_empty() || text_edit.is_some() {
          block_edits.push(PlannedBlockEdit {
            id: id.clone(),
            block,
            prop_changes: changes,
            text_edit,
          });
        }
      }
    }
  }

  for id in plan.removed() {
    let Some(base) = baseline.pool.get(id) else {
      return Err(ParseError::InvalidBinary);
    };
    if old.get(id.as_str()).is_some_and(|n| n.opaque.is_some()) {
      return Err(failure(id, "opaque", MergeError::ConcurrentEdit));
    }
    if let Some(now) = current.pool.get(id)
      && observe(Value::Map(base.clone()), budget).map_err(|e| failure(id, "blocks", e))?
        != observe(Value::Map(now.clone()), budget).map_err(|e| failure(id, "blocks", e))?
    {
      return Err(failure(id, "blocks", MergeError::ConcurrentEdit));
    }
  }

  let mut stamp_existing = Vec::new();
  if context.is_some() {
    for (id, value) in &ids {
      if matches!(id, NodeId::Existing(_)) && allowed.contains_key(value) {
        let block = blocks
          .get(value)
          .and_then(|v| v.to_map())
          .ok_or(ParseError::InvalidBinary)?;
        let flavour = get_string(&block, "sys:flavour");
        stamp_existing.push((value.clone(), block, flavour));
      }
    }
    for (id, _, _) in &stamp_existing {
      let entry = allowed.entry(id.clone()).or_default();
      entry.insert("prop:meta:updatedAt".into());
      entry.insert("prop:meta:updatedBy".into());
    }
  }

  if new_blocks.is_empty() && block_edits.is_empty() && children_edits.is_empty() && plan.removed().is_empty() {
    return Ok(ExecutionOutput { ids, delta: None });
  }

  let ((), delta) = commit_single_transaction(&current.doc, |tx| {
    if !new_blocks.is_empty() {
      let mut blocks_tx = tx.map(&blocks)?;
      for (block_id, detached) in new_blocks {
        blocks_tx.insert(block_id, Value::Map(detached))?;
      }
    }
    for edit in block_edits {
      if !edit.prop_changes.is_empty() {
        let mut block_tx = tx.map(&edit.block)?;
        for (key, value) in edit.prop_changes {
          if let Some(value) = value {
            block_tx.insert(key, value)?;
          } else {
            block_tx.remove(&key);
          }
        }
      }
      if let Some((text, text_identity, text_plan)) = edit.text_edit {
        let mut text_tx = tx.text(&text)?;
        text_plan
          .apply_in_tx(&mut text_tx, &text_identity)
          .map_err(|e| failure(&edit.id, "prop:text", e))?;
      }
    }
    for edit in children_edits {
      match edit {
        PlannedChildrenEdit::Replace { block, array } => {
          tx.map(&block)?
            .insert("sys:children".to_string(), Value::Array(array))?;
        }
        PlannedChildrenEdit::Patch { array, current, target } => {
          let mut array_tx = tx.array(&array)?;
          patch_children_in_tx(&mut array_tx, &current, &target)?;
        }
      }
    }
    if !plan.removed().is_empty() {
      let mut blocks_tx = tx.map(&blocks)?;
      for id in plan.removed() {
        blocks_tx.remove(id);
      }
    }
    if let Some(context) = context {
      for (_, block, flavour) in stamp_existing {
        let mut block_tx = tx.map(&block)?;
        context.stamp_in_tx(&mut block_tx, flavour.as_deref(), false)?;
      }
    }
    Ok(())
  })?;

  let after_pool = blocks
    .iter()
    .map(|(id, v)| Ok((id, v.to_map().ok_or(ParseError::InvalidBinary)?)))
    .collect::<Result<HashMap<_, _>, ParseError>>()?;
  let after = snapshot_blocks(&after_pool, budget)?;
  let removed: HashSet<_> = plan.removed().iter().collect();
  for (id, mut old_value) in snapshots {
    if removed.contains(&id) {
      continue;
    }
    let mut new_value = after
      .get(&id)
      .cloned()
      .ok_or_else(|| failure(&id, "retention", MergeError::InvalidProjection))?;
    if let Some(keys) = allowed.get(&id)
      && let (ObservedValue::Map(_, old_fields), ObservedValue::Map(_, new_fields)) = (&mut old_value, &mut new_value)
    {
      for key in keys {
        old_fields.remove(key);
        new_fields.remove(key);
      }
    }
    if old_value != new_value {
      return Err(failure(&id, "retention", MergeError::InvalidProjection));
    }
  }
  Ok(ExecutionOutput { ids, delta })
}

fn plan_children_edit(
  doc: &super::Doc,
  block: Map,
  current: Vec<String>,
  target: Vec<String>,
) -> Result<PlannedChildrenEdit, ParseError> {
  if let Some(array) = block.get("sys:children").and_then(|value| value.to_array()) {
    Ok(PlannedChildrenEdit::Patch { array, current, target })
  } else {
    let array = build_children(doc, &target)?;
    Ok(PlannedChildrenEdit::Replace { block, array })
  }
}

fn scalar_properties(block: &Map) -> BTreeMap<String, Any> {
  block
    .iter()
    .filter_map(|(key, value)| value.to_any().map(|value| (key, value)))
    .collect()
}
fn snapshot_blocks(
  pool: &HashMap<String, Map>,
  budget: &mut WorkBudget,
) -> Result<BTreeMap<String, ObservedValue>, ParseError> {
  pool
    .iter()
    .map(|(id, map)| {
      Ok((
        id.clone(),
        observe(Value::Map(map.clone()), budget).map_err(|e| failure(id, "retention", e))?,
      ))
    })
    .collect()
}

fn validate_dependencies(
  id: &str,
  kind: &str,
  baseline: &BTreeMap<String, Any>,
  current: &BTreeMap<String, Any>,
  changes: &BTreeMap<String, Option<Any>>,
) -> Result<(), ParseError> {
  let (identity, dependents): (&str, &[&str]) = match kind {
    "affine:list" => ("prop:type", &["prop:checked", "prop:order"]),
    "affine:image" => ("prop:sourceId", &["prop:width", "prop:height", "prop:caption"]),
    "affine:bookmark" => (
      "prop:url",
      &[
        "prop:title",
        "prop:description",
        "prop:icon",
        "prop:image",
        "prop:caption",
      ],
    ),
    "affine:embed-youtube" => ("prop:videoId", &["prop:title", "prop:description", "prop:thumbnail"]),
    _ => return Ok(()),
  };
  if changes.contains_key(identity) {
    for key in dependents {
      if baseline.get(*key) != current.get(*key) && !changes.contains_key(*key) {
        return Err(failure(id, key, MergeError::ConcurrentEdit));
      }
      if kind != "affine:list" && current.contains_key(*key) && !changes.contains_key(*key) {
        return Err(failure(id, key, MergeError::UnsupportedMetadataEffect((*key).into())));
      }
    }
  } else if dependents.iter().any(|key| changes.contains_key(*key)) && baseline.get(identity) != current.get(identity) {
    return Err(failure(id, identity, MergeError::ConcurrentEdit));
  }
  Ok(())
}
