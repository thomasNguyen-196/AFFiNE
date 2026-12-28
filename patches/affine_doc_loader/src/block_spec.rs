pub(crate) const MAX_BLOCKS: usize = 20_000;

use y_octo::TextDeltaOp;

use super::{
  ParseError,
  blocksuite::get_string,
  schema::{
    PROP_CAPTION, PROP_CHECKED, PROP_COLUMN_ID_SUFFIX, PROP_COLUMNS_PREFIX, PROP_HEIGHT, PROP_LANGUAGE, PROP_ORDER,
    PROP_ORDER_SUFFIX, PROP_ROW_ID_SUFFIX, PROP_ROWS_PREFIX, PROP_SOURCE_ID, PROP_TEXT, PROP_TYPE, PROP_URL,
    PROP_VIDEO_ID, PROP_WIDTH, SYS_FLAVOUR, table_cell_text_key,
  },
  value::{AnyRead, MapRead, TextRead, ValueRead, value_to_f64, value_to_string},
};

/// Block flavours used in AFFiNE documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockFlavour {
  Paragraph,
  List,
  Code,
  Divider,
  Image,
  Table,
  Bookmark,
  EmbedYoutube,
  EmbedIframe,
  Callout,
}

impl BlockFlavour {
  pub fn as_str(&self) -> &'static str {
    match self {
      BlockFlavour::Paragraph => "affine:paragraph",
      BlockFlavour::List => "affine:list",
      BlockFlavour::Code => "affine:code",
      BlockFlavour::Divider => "affine:divider",
      BlockFlavour::Image => "affine:image",
      BlockFlavour::Table => "affine:table",
      BlockFlavour::Bookmark => "affine:bookmark",
      BlockFlavour::EmbedYoutube => "affine:embed-youtube",
      BlockFlavour::EmbedIframe => "affine:embed-iframe",
      BlockFlavour::Callout => "affine:callout",
    }
  }

  pub fn from_str(value: &str) -> Option<Self> {
    match value {
      "affine:paragraph" => Some(BlockFlavour::Paragraph),
      "affine:list" => Some(BlockFlavour::List),
      "affine:code" => Some(BlockFlavour::Code),
      "affine:divider" => Some(BlockFlavour::Divider),
      "affine:image" => Some(BlockFlavour::Image),
      "affine:table" => Some(BlockFlavour::Table),
      "affine:bookmark" => Some(BlockFlavour::Bookmark),
      "affine:embed-youtube" => Some(BlockFlavour::EmbedYoutube),
      "affine:embed-iframe" => Some(BlockFlavour::EmbedIframe),
      "affine:callout" => Some(BlockFlavour::Callout),
      _ => None,
    }
  }
}

/// Block types for paragraphs and lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockType {
  // Paragraph types
  Text,
  H1,
  H2,
  H3,
  H4,
  H5,
  H6,
  Quote,
  // List types
  Bulleted,
  Numbered,
  Todo,
  // Preserve unknown types when loading from ydoc.
  Unknown(String),
}

impl BlockType {
  pub fn as_str(&self) -> &str {
    match self {
      BlockType::Text => "text",
      BlockType::H1 => "h1",
      BlockType::H2 => "h2",
      BlockType::H3 => "h3",
      BlockType::H4 => "h4",
      BlockType::H5 => "h5",
      BlockType::H6 => "h6",
      BlockType::Quote => "quote",
      BlockType::Bulleted => "bulleted",
      BlockType::Numbered => "numbered",
      BlockType::Todo => "todo",
      BlockType::Unknown(value) => value.as_str(),
    }
  }

  pub fn from_str(value: &str) -> Option<Self> {
    match value {
      "text" => Some(BlockType::Text),
      "h1" => Some(BlockType::H1),
      "h2" => Some(BlockType::H2),
      "h3" => Some(BlockType::H3),
      "h4" => Some(BlockType::H4),
      "h5" => Some(BlockType::H5),
      "h6" => Some(BlockType::H6),
      "quote" => Some(BlockType::Quote),
      "bulleted" => Some(BlockType::Bulleted),
      "numbered" => Some(BlockType::Numbered),
      "todo" => Some(BlockType::Todo),
      _ => None,
    }
  }

  pub fn from_str_lossy(value: String) -> Self {
    Self::from_str(&value).unwrap_or(BlockType::Unknown(value))
  }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ImageSpec {
  pub(super) source_id: String,
  pub(super) caption: Option<String>,
  pub(super) width: Option<f64>,
  pub(super) height: Option<f64>,
}

impl ImageSpec {
  pub(super) fn render_markdown(&self, blob_url: &str) -> String {
    let caption = self.caption.as_deref().unwrap_or("");
    // A stored size below 1 (AFFiNE writes 0) means the image keeps its own
    // size.
    let size = |value: Option<f64>| value.filter(|value| *value >= 1.0).map(|value| value.round());
    let (width, height) = (size(self.width), size(self.height));

    if width.is_none() && height.is_none() && caption.is_empty() {
      return format!("![{}]({blob_url})\n\n", self.source_id);
    }
    let alt = caption.replace('&', "&amp;").replace('"', "&quot;");
    let mut tag = format!("<img src=\"{blob_url}\" alt=\"{alt}\"");
    for (name, value) in [("width", width), ("height", height)] {
      if let Some(value) = value {
        tag.push_str(&format!(" {name}=\"{value}\""));
      }
    }
    tag.push_str(" />\n\n");
    tag
  }

  pub(super) fn from_block_map(block: &impl MapRead) -> Self {
    let source_id = get_string(block, PROP_SOURCE_ID).unwrap_or_default();
    let caption = get_string(block, PROP_CAPTION);
    let width = block.get_value(PROP_WIDTH).and_then(value_to_f64);
    let height = block.get_value(PROP_HEIGHT).and_then(value_to_f64);
    ImageSpec {
      source_id,
      caption,
      width,
      height,
    }
  }

  pub(super) fn normalize_source(src: &str) -> Result<String, ParseError> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
      return Err(ParseError::ParserError("invalid_image_source".into()));
    }
    if let Some(rest) = trimmed.strip_prefix("blob://") {
      if rest.is_empty() {
        return Err(ParseError::ParserError("invalid_image_source".into()));
      }
      return Ok(rest.to_string());
    }
    if !trimmed.contains('/') && !trimmed.contains(':') {
      return Ok(trimmed.to_string());
    }
    if let Some(pos) = trimmed.rfind("/blobs/") {
      let id = &trimmed[pos + "/blobs/".len()..];
      let id = id.split(['?', '#']).next().unwrap_or("");
      if !id.is_empty() {
        return Ok(id.to_string());
      }
    }
    Err(ParseError::ParserError(format!("unsupported_image_source:{trimmed}")))
  }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct TableSpec {
  pub(super) rows: Vec<Vec<Vec<TextDeltaOp>>>,
}

impl TableSpec {
  pub(super) fn from_block_map(block: &impl MapRead) -> Self {
    let mut row_entries: Vec<(String, String)> = Vec::new();
    let mut column_entries: Vec<(String, String)> = Vec::new();

    for key in block.keys() {
      let key = key.as_ref();
      if key.starts_with(PROP_ROWS_PREFIX)
        && key.ends_with(PROP_ROW_ID_SUFFIX)
        && let Some(row_id) = block.get_value(key).and_then(|value| value_to_string(&value))
      {
        let base = key.trim_end_matches(PROP_ROW_ID_SUFFIX);
        let order_key = format!("{base}{PROP_ORDER_SUFFIX}");
        let order = block
          .get_value(&order_key)
          .and_then(|value| value_to_string(&value))
          .unwrap_or_default();
        row_entries.push((order, row_id));
      }
      if key.starts_with(PROP_COLUMNS_PREFIX)
        && key.ends_with(PROP_COLUMN_ID_SUFFIX)
        && let Some(column_id) = block.get_value(key).and_then(|value| value_to_string(&value))
      {
        let base = key.trim_end_matches(PROP_COLUMN_ID_SUFFIX);
        let order_key = format!("{base}{PROP_ORDER_SUFFIX}");
        let order = block
          .get_value(&order_key)
          .and_then(|value| value_to_string(&value))
          .unwrap_or_default();
        column_entries.push((order, column_id));
      }
    }

    row_entries.sort_by(|a, b| a.0.cmp(&b.0));
    column_entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rows = Vec::new();
    for (_, row_id) in row_entries {
      let mut row = Vec::new();
      for (_, column_id) in &column_entries {
        let cell_key = table_cell_text_key(&row_id, column_id);
        let cell = block
          .get_value(&cell_key)
          .and_then(|value| value.as_text_view())
          .map(|text| text.delta())
          .unwrap_or_default();
        row.push(cell);
      }
      rows.push(row);
    }

    Self { rows }
  }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct BookmarkSpec {
  pub(super) url: String,
  pub(super) caption: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct EmbedYoutubeSpec {
  pub(super) video_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct EmbedIframeSpec {
  pub(super) url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct BlockSpec {
  pub(super) flavour: BlockFlavour,
  pub(super) block_type: Option<BlockType>,
  pub(super) text: Vec<TextDeltaOp>,
  pub(super) checked: Option<bool>,
  pub(super) language: Option<String>,
  pub(super) order: Option<i64>,
  pub(super) image: Option<ImageSpec>,
  pub(super) table: Option<TableSpec>,
  pub(super) bookmark: Option<BookmarkSpec>,
  pub(super) embed_youtube: Option<EmbedYoutubeSpec>,
  pub(super) embed_iframe: Option<EmbedIframeSpec>,
  pub(super) callout_emoji: Option<String>,
}

impl BlockSpec {
  pub(super) fn block_type_str(&self) -> Option<&str> {
    self.block_type.as_ref().map(BlockType::as_str)
  }

  pub(super) fn from_block_map(block: &impl MapRead) -> Result<Self, ParseError> {
    let flavour_value = get_string(block, SYS_FLAVOUR).unwrap_or_default();
    let Some(flavour) = BlockFlavour::from_str(&flavour_value) else {
      return Err(ParseError::ParserError(format!(
        "unsupported block flavour: {flavour_value}"
      )));
    };
    Ok(Self::from_block_map_with_flavour(block, flavour))
  }

  pub(super) fn from_block_map_with_flavour(block: &impl MapRead, flavour: BlockFlavour) -> Self {
    if flavour == BlockFlavour::Image {
      return BlockSpec {
        flavour,
        block_type: None,
        text: Vec::new(),
        checked: None,
        language: None,
        order: None,
        image: Some(ImageSpec::from_block_map(block)),
        table: None,
        bookmark: None,
        embed_youtube: None,
        embed_iframe: None,
        callout_emoji: None,
      };
    }

    if flavour == BlockFlavour::Table {
      return BlockSpec {
        flavour,
        block_type: None,
        text: Vec::new(),
        checked: None,
        language: None,
        order: None,
        image: None,
        table: Some(TableSpec::from_block_map(block)),
        bookmark: None,
        embed_youtube: None,
        embed_iframe: None,
        callout_emoji: None,
      };
    }

    if flavour == BlockFlavour::Bookmark {
      return BlockSpec {
        flavour,
        block_type: None,
        text: Vec::new(),
        checked: None,
        language: None,
        order: None,
        image: None,
        table: None,
        bookmark: Some(BookmarkSpec {
          url: get_string(block, PROP_URL).unwrap_or_default(),
          caption: get_string(block, PROP_CAPTION),
        }),
        embed_youtube: None,
        embed_iframe: None,
        callout_emoji: None,
      };
    }

    if flavour == BlockFlavour::EmbedYoutube {
      return BlockSpec {
        flavour,
        block_type: None,
        text: Vec::new(),
        checked: None,
        language: None,
        order: None,
        image: None,
        table: None,
        bookmark: None,
        embed_youtube: Some(EmbedYoutubeSpec {
          video_id: get_string(block, PROP_VIDEO_ID).unwrap_or_default(),
        }),
        embed_iframe: None,
        callout_emoji: None,
      };
    }

    if flavour == BlockFlavour::EmbedIframe {
      return BlockSpec {
        flavour,
        block_type: None,
        text: Vec::new(),
        checked: None,
        language: None,
        order: None,
        image: None,
        table: None,
        bookmark: None,
        embed_youtube: None,
        embed_iframe: Some(EmbedIframeSpec {
          url: get_string(block, PROP_URL).unwrap_or_default(),
        }),
        callout_emoji: None,
      };
    }

    let block_type = match get_string(block, PROP_TYPE) {
      Some(value) => Some(BlockType::from_str_lossy(value)),
      None => match flavour {
        BlockFlavour::Paragraph => Some(BlockType::Text),
        BlockFlavour::List => Some(BlockType::Bulleted),
        _ => None,
      },
    };

    let text = block
      .get_value(PROP_TEXT)
      .and_then(|v| v.as_text_view())
      .map(|text| text.delta())
      .unwrap_or_default();

    let checked = block
      .get_value(PROP_CHECKED)
      .and_then(|value| value.as_any_read().and_then(|any| any.as_bool()));
    let language = get_string(block, PROP_LANGUAGE);
    let order = block
      .get_value(PROP_ORDER)
      .and_then(|value| value.as_any_read().and_then(|any| any.as_i64()));

    BlockSpec {
      flavour,
      block_type,
      text,
      checked,
      language,
      order,
      image: None,
      table: None,
      bookmark: None,
      embed_youtube: None,
      embed_iframe: None,
      callout_emoji: if flavour == BlockFlavour::Callout {
        get_string(block, "prop:emoji")
      } else {
        None
      },
    }
  }
}

#[derive(Debug, Clone)]
pub(super) struct BlockNode {
  pub(super) id: Option<String>,
  pub(super) spec: BlockSpec,
  pub(super) children: Vec<BlockNode>,
}

pub(super) trait TreeNode {
  fn children(&self) -> &[Self]
  where
    Self: Sized;
}

impl TreeNode for BlockNode {
  fn children(&self) -> &[BlockNode] {
    &self.children
  }
}

pub(super) fn count_tree_nodes<T: TreeNode>(nodes: &[T]) -> usize {
  nodes.iter().map(|node| 1 + count_tree_nodes(node.children())).sum()
}

#[cfg(test)]
#[path = "tests/block_spec.rs"]
mod tests;
