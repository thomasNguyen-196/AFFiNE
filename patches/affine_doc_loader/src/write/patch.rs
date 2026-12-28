use std::collections::HashSet;

use y_octo::ArrayWrite;

use super::ParseError;

pub(crate) fn patch_children_in_tx(
  array: &mut ArrayWrite<'_, '_>,
  current: &[String],
  children: &[String],
) -> Result<(), ParseError> {
  if current == children {
    return Ok(());
  }
  let mut remaining: HashSet<_> = children.iter().collect();
  let mut index = 0;
  let mut old = 0;
  for child in children {
    while old < current.len() && current[old] != *child && !remaining.contains(&current[old]) {
      array.remove(index, 1)?;
      old += 1;
    }
    if current.get(old) == Some(child) {
      old += 1;
    } else {
      array.insert(index, child.clone())?;
    }
    remaining.remove(child);
    index += 1;
  }
  if old < current.len() {
    array.remove(index, (current.len() - old) as u64)?;
  }
  Ok(())
}
