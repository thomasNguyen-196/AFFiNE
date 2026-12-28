use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use y_octo::TextDeltaOp;

use super::{
  BlockFlavour, BlockSpec, BlockType, DEFAULT_PAGE_TITLE, DeltaToMdOptions, DocContext, MapRead, MarkdownLinks,
  MarkdownRenderer, MarkdownWriter, NOTE_FLAVOUR, PAGE_FLAVOUR, PROP_CAPTION, PROP_SOURCE_ID, PROP_TITLE, PROP_TYPE,
  ParseError, ValueRead, any_truthy, build_database_table, database_table_markdown, delta_ops_to_plain_text,
  get_flavour, get_list_depth, get_string, list_indent, load_read_doc,
};

const KNOWN_UNSUPPORTED_FLAVOURS: [&str; 10] = [
  "affine:attachment",
  "affine:callout",
  "affine:note",
  "affine:edgeless-text",
  "affine:embed-linked-doc",
  "affine:embed-synced-doc",
  "affine:frame",
  "affine:latex",
  "affine:surface",
  "affine:surface-ref",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkdownResult {
  pub title: String,
  pub markdown: String,
  pub known_unsupported_blocks: Vec<String>,
  pub unknown_blocks: Vec<String>,
}

pub fn parse_doc_to_markdown(
  doc_bin: Vec<u8>,
  _doc_id: String,
  ai_editable: bool,
  doc_url_prefix: Option<String>,
) -> Result<MarkdownResult, ParseError> {
  let doc = load_read_doc(doc_bin)?;
  let blocks_map = doc
    .map("blocks")
    .ok_or_else(|| ParseError::ParserError("blocks map not found".into()))?;
  parse_blocks_to_markdown(&blocks_map, ai_editable, None, DeltaToMdOptions::new(doc_url_prefix))
    .map(|page| page.content)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageMarkdown {
  /// The author's frontmatter: the YAML between the `---` fences of a first
  /// paragraph written as frontmatter, which is left out of the body.
  pub frontmatter: Option<String>,
  /// The H1 the body started with, when it was left out because it repeats
  /// the page title.
  pub dropped_heading: Option<String>,
  /// The body, which holds no H1: when one remains, every heading moves one
  /// level down.
  pub content: MarkdownResult,
}

/// Renders a page as a docs site shows it under `title`, which the caller
/// writes as the page's only H1 (see [`PageMarkdown`]). Notes shown only on the
/// edgeless canvas are left out, headings whose whole text is bold drop the
/// bold, and doc references and blobs are resolved by `links`.
pub fn parse_doc_to_page_markdown(
  doc_bin: Vec<u8>,
  title: &str,
  links: &dyn MarkdownLinks,
) -> Result<PageMarkdown, ParseError> {
  let doc = load_read_doc(doc_bin)?;
  let blocks_map = doc
    .map("blocks")
    .ok_or_else(|| ParseError::ParserError("blocks map not found".into()))?;
  parse_blocks_to_markdown(&blocks_map, false, Some(title), DeltaToMdOptions::with_links(links))
}

pub(super) fn parse_blocks_to_markdown<M: MapRead>(
  blocks_map: &M,
  ai_editable: bool,
  page_title: Option<&str>,
  md_options: DeltaToMdOptions,
) -> Result<PageMarkdown, ParseError> {
  let mut page = PageMarkdown {
    frontmatter: None,
    dropped_heading: None,
    content: MarkdownResult {
      title: "".into(),
      markdown: "".into(),
      known_unsupported_blocks: vec![],
      unknown_blocks: vec![],
    },
  };
  if blocks_map.is_empty() {
    return Ok(page);
  }
  let context = DocContext::from_blocks_map(blocks_map, PAGE_FLAVOUR)?
    .ok_or_else(|| ParseError::ParserError("root block not found".into()))?;
  let root_block_id = context.root_block_id.clone();
  let mut walker = context.walker();
  let mut doc_title = String::from(DEFAULT_PAGE_TITLE);
  let mut markdown = String::new();
  let mut known_unsupported_blocks = Vec::new();
  let mut unknown_blocks = Vec::new();
  let mut skipped_subtrees = HashSet::new();
  let mut headings = Vec::new();
  let renderer = MarkdownRenderer::new(&md_options);
  while let Some((_parent_block_id, block_id)) = walker.next() {
    let Some(block) = context.block_pool.get(&block_id) else {
      continue;
    };
    let Some(flavour) = get_flavour(block) else {
      continue;
    };
    if flavour == PAGE_FLAVOUR {
      walker.enqueue_children(&block_id, block);
      doc_title = get_string(block, "prop:title").unwrap_or_default();
      continue;
    }
    let parent_flavour = context
      .parent_lookup
      .get(&block_id)
      .and_then(|id| context.block_pool.get(id))
      .and_then(get_flavour);
    if parent_flavour.as_deref() == Some("affine:database") {
      continue;
    }
    walker.enqueue_children(&block_id, block);
    let ai_block = ai_editable && block_level(&block_id, &root_block_id, &context.parent_lookup) == 2;
    if ai_block && flavour == "affine:callout" {
      markdown.push_str(&format!(
        "<!-- block_id={block_id} flavour={flavour} -->\n<!-- block_id={block_id} flavour={flavour} end -->\n"
      ));
      skipped_subtrees.insert(block_id.clone());
      continue;
    }
    if ai_block
      && (is_known_unsupported_flavour(&flavour)
        || (BlockFlavour::from_str(&flavour).is_none() && flavour != "affine:database"))
    {
      markdown.push_str(&format!(
        "<!-- block_id={block_id} flavour={flavour} -->\n<!-- unsupported_block_flavour:{flavour} block_id={block_id} \
         -->\n<!-- block_id={block_id} flavour={flavour} end -->\n"
      ));
      skipped_subtrees.insert(block_id.clone());
    }
    let embed_links = md_options.links().filter(|_| {
      matches!(
        flavour.as_str(),
        "affine:attachment" | "affine:embed-linked-doc" | "affine:embed-synced-doc"
      )
    });
    if embed_links.is_none() && is_known_unsupported_flavour(&flavour) {
      known_unsupported_blocks.push(format!("{block_id}:{flavour}"));
      if is_edgeless_flavour(&flavour)
        || (page_title.is_some()
          && flavour == NOTE_FLAVOUR
          && get_string(block, "prop:displayMode").as_deref() == Some("edgeless"))
      {
        skipped_subtrees.insert(block_id.clone());
      }
      continue;
    }
    if embed_links.is_none() && BlockFlavour::from_str(&flavour).is_none() && flavour != "affine:database" {
      unknown_blocks.push(format!("{block_id}:{flavour}"));
      skipped_subtrees.insert(block_id.clone());
      continue;
    }
    if has_skipped_ancestor(&block_id, &context.parent_lookup, &skipped_subtrees) {
      continue;
    }
    let mut block_markdown = String::new();
    let mut flow_block = true;
    if let Some(links) = embed_links {
      let Some(embed) = page_embed_markdown(block, &flavour, links) else {
        continue;
      };
      block_markdown = embed;
    } else if flavour == "affine:database" {
      flow_block = false;
      let title = get_string(block, "prop:title").unwrap_or_default();
      block_markdown.push_str(&format!("\n### {title}\n"));
      if let Some(table) = build_database_table(block, &context, &md_options.table_cell())
        && let Some(table_md) = database_table_markdown(table)
      {
        MarkdownWriter::new(&mut block_markdown).push_table(&table_md);
      }
    } else {
      let Some(block_flavour) = BlockFlavour::from_str(&flavour) else {
        continue;
      };
      let mut spec = BlockSpec::from_block_map_with_flavour(block, block_flavour);
      // Authors put fence meta (`title="demo.js" {1}`) in the code caption.
      if page_title.is_some()
        && block_flavour == BlockFlavour::Code
        && let Some(caption) = get_string(block, PROP_CAPTION).filter(|caption| !caption.trim().is_empty())
      {
        let language = spec
          .language
          .as_deref()
          .filter(|language| !language.is_empty())
          .unwrap_or("text");
        spec.language = Some(format!("{language} {}", caption.trim()));
      }
      if page_title.is_some() && block_flavour == BlockFlavour::Paragraph {
        let text = delta_ops_to_plain_text(&spec.text);
        let level = heading_level(spec.block_type.as_ref());
        if markdown.trim().is_empty() && page.dropped_heading.is_none() {
          if page.frontmatter.is_none()
            && level.is_none()
            && let Some(yaml) = text
              .strip_prefix("---\n")
              .and_then(|rest| rest.trim_end().strip_suffix("\n---"))
          {
            page.frontmatter = Some(yaml.to_string());
            continue;
          }
          let words = |text: &str| text.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>();
          if level == Some(1) && page_title.is_some_and(|title| words(title) == words(&text)) {
            page.dropped_heading = Some(text.trim().to_string());
            continue;
          }
        }
        if let Some(level) = level {
          if spec.text.iter().all(|op| match op {
            TextDeltaOp::Insert { format, .. } => format.as_ref().and_then(|f| f.get("bold")).is_some_and(any_truthy),
            _ => true,
          }) {
            for op in &mut spec.text {
              if let TextDeltaOp::Insert {
                format: Some(format), ..
              } = op
              {
                format.remove("bold");
              }
            }
          }
          headings.push((markdown.len(), level));
        }
      }
      if block_flavour == BlockFlavour::List {
        let list_depth = get_list_depth(&block_id, &context.parent_lookup, &context.block_pool);
        renderer.write_block(&mut block_markdown, &spec, list_depth);
        flow_block = false;
      } else {
        renderer.write_block(&mut block_markdown, &spec, 0);
      }
    }
    // Anything but a list item ends the preceding item's paragraph, and inside
    // a list item it is indented to stay in that item.
    if flow_block {
      if !markdown.is_empty() && !markdown.ends_with("\n\n") {
        markdown.push('\n');
      }
      let list_depth = get_list_depth(&block_id, &context.parent_lookup, &context.block_pool);
      if list_depth > 0 {
        let indent = list_indent(list_depth);
        block_markdown = block_markdown
          .split_inclusive('\n')
          .map(|line| {
            if line.trim().is_empty() {
              line.to_string()
            } else {
              format!("{indent}{line}")
            }
          })
          .collect();
      }
    }
    if ai_block {
      markdown.push_str(&format!("<!-- block_id={block_id} flavour={flavour} -->\n"));
    }
    markdown.push_str(&block_markdown);
    if ai_block && matches!(flavour.as_str(), "affine:database" | "affine:callout") {
      markdown.push_str(&format!("<!-- block_id={block_id} flavour={flavour} end -->\n"));
    }
  }
  if headings.iter().any(|&(_, level)| level == 1) {
    for &(offset, level) in headings.iter().rev() {
      if level < 6
        && let Some(hash) = markdown[offset..].find('#')
      {
        markdown.insert(offset + hash, '#');
      }
    }
  }
  page.content = MarkdownResult {
    title: doc_title,
    markdown,
    known_unsupported_blocks,
    unknown_blocks,
  };
  Ok(page)
}

/// The page view of a block that links a blob or another doc: an embedded
/// video plays in place, any other attachment is a link to its file, and a doc
/// card is a link labelled like an inline reference.
fn page_embed_markdown(block: &impl MapRead, flavour: &str, links: &dyn MarkdownLinks) -> Option<String> {
  match flavour {
    "affine:attachment" => {
      let source_id = get_string(block, PROP_SOURCE_ID).filter(|id| !id.is_empty())?;
      let url = links.blob_url(&source_id);
      let embedded = block
        .get_value("prop:embed")
        .and_then(|value| value.as_any_read().map(|any| any_truthy(&any)))
        .unwrap_or(false);
      if embedded && get_string(block, PROP_TYPE).is_some_and(|mime| mime.starts_with("video/")) {
        return Some(format!("<video src=\"{url}\" controls preload=\"auto\" />\n\n"));
      }
      let name = get_string(block, "prop:name").filter(|name| !name.trim().is_empty());
      let mut label = String::new();
      for ch in name.as_deref().unwrap_or(&source_id).chars() {
        if ch.is_ascii_punctuation() {
          label.push('\\');
        }
        label.push(ch);
      }
      Some(format!("[{label}]({url})\n\n"))
    }
    "affine:embed-linked-doc" | "affine:embed-synced-doc" => {
      let page_id = get_string(block, "prop:pageId")?;
      let (label, href) = links.doc_link(&page_id, get_string(block, PROP_TITLE).as_deref());
      Some(format!("[{label}]({href})\n\n"))
    }
    _ => None,
  }
}

fn heading_level(block_type: Option<&BlockType>) -> Option<usize> {
  match block_type? {
    BlockType::H1 => Some(1),
    BlockType::H2 => Some(2),
    BlockType::H3 => Some(3),
    BlockType::H4 => Some(4),
    BlockType::H5 => Some(5),
    BlockType::H6 => Some(6),
    _ => None,
  }
}

fn is_known_unsupported_flavour(flavour: &str) -> bool {
  KNOWN_UNSUPPORTED_FLAVOURS.contains(&flavour) || flavour.starts_with("affine:edgeless-")
}

fn is_edgeless_flavour(flavour: &str) -> bool {
  matches!(flavour, "affine:surface" | "affine:frame" | "affine:surface-ref") || flavour.starts_with("affine:edgeless-")
}

fn has_skipped_ancestor(
  block_id: &str,
  parent_lookup: &HashMap<String, String>,
  skipped_subtrees: &HashSet<String>,
) -> bool {
  let mut cursor = parent_lookup.get(block_id).cloned();
  while let Some(parent_id) = cursor {
    if skipped_subtrees.contains(&parent_id) {
      return true;
    }
    cursor = parent_lookup.get(&parent_id).cloned();
  }
  false
}

fn block_level(block_id: &str, root_id: &str, parent_lookup: &HashMap<String, String>) -> usize {
  let mut level = 0;
  let mut cursor = block_id;
  while let Some(parent) = parent_lookup.get(cursor) {
    level += 1;
    if parent == root_id {
      break;
    }
    cursor = parent;
  }
  level
}
