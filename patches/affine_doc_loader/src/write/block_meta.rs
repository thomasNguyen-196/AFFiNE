use y_octo::MapWrite;

use super::{Any, Map, ParseError, get_string};

/// Actor and time for newly created or changed content blocks.
/// Existing creation facts are preserved, including absent historical facts.
pub struct BlockWriteContext<'a> {
  pub actor_user_id: &'a str,
  pub timestamp_ms: i64,
}

impl BlockWriteContext<'_> {
  pub(crate) fn stamp(&self, block: &mut Map, created: bool) -> Result<(), ParseError> {
    if !is_stampable_flavour(get_string(block, "sys:flavour").as_deref()) {
      return Ok(());
    }
    for event in stamp_events(created) {
      block.insert(
        format!("prop:meta:{event}At"),
        Any::Float64((self.timestamp_ms as f64).into()),
      )?;
      block.insert(
        format!("prop:meta:{event}By"),
        Any::String(self.actor_user_id.to_string()),
      )?;
    }
    Ok(())
  }

  pub(crate) fn stamp_in_tx(
    &self,
    block: &mut MapWrite<'_, '_>,
    flavour: Option<&str>,
    created: bool,
  ) -> Result<(), ParseError> {
    if !is_stampable_flavour(flavour) {
      return Ok(());
    }
    for event in stamp_events(created) {
      block.insert(
        format!("prop:meta:{event}At"),
        Any::Float64((self.timestamp_ms as f64).into()),
      )?;
      block.insert(
        format!("prop:meta:{event}By"),
        Any::String(self.actor_user_id.to_string()),
      )?;
    }
    Ok(())
  }
}

fn is_stampable_flavour(flavour: Option<&str>) -> bool {
  matches!(
    flavour,
    Some(
      "affine:paragraph"
        | "affine:list"
        | "affine:code"
        | "affine:image"
        | "affine:table"
        | "affine:bookmark"
        | "affine:callout"
        | "affine:embed-youtube"
    )
  )
}

fn stamp_events(created: bool) -> &'static [&'static str] {
  if created { &["created", "updated"] } else { &["updated"] }
}
