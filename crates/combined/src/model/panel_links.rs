//! The permalinks a Markdown panel's text holds where a snippet goes: alone in a paragraph or a
//! list item (SPEC.md, Snippets). pulldown-cmark decides, with the extensions the app's renderer
//! has; this is the only module that uses it. Pure.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use super::permalink::{Permalink, URL_MAX_BYTES};

/// The most links kept of one text. The app shows a fifth as many.
pub const PANEL_LINKS_MAX: usize = 100;

/// The links of one text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelLinks(Vec<Permalink>);

/// What a paragraph or a list item holds so far.
#[derive(Default)]
struct Block {
    link: Option<String>,
    /// The text outside a link, kept while it could be a URL.
    text: String,
    /// It holds more than one link or one bare URL can be.
    more: bool,
}

impl Block {
    fn write(&mut self, text: &str) {
        if self.link.is_some() {
            self.more |= !text.trim().is_empty();
        } else if self.text.len() + text.len() <= URL_MAX_BYTES {
            self.text.push_str(text);
        } else {
            // What isn't kept can't be said to be nothing.
            self.more = true;
        }
    }

    /// The link that is all the block holds.
    fn alone(self) -> Option<Permalink> {
        let url = match &self.link {
            _ if self.more => return None,
            Some(url) => url,
            None => self.text.trim(),
        };
        Permalink::parse(url)
    }
}

impl PanelLinks {
    /// One pass over `source`.
    pub fn read(source: &str) -> PanelLinks {
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
        let mut links = Vec::new();
        // The paragraphs and list items open now.
        let mut blocks: Vec<Block> = Vec::new();
        let mut in_link = false;
        for event in Parser::new_ext(source, options) {
            if links.len() == PANEL_LINKS_MAX {
                break;
            }
            // What is in a link's own words is part of the link.
            if in_link {
                in_link = event != Event::End(TagEnd::Link);
                continue;
            }
            match event {
                // An item that holds a paragraph holds more than a link; the paragraph may not.
                Event::Start(Tag::Paragraph) => {
                    if let Some(outer) = blocks.last_mut() {
                        outer.more = true;
                    }
                    blocks.push(Block::default());
                }
                Event::Start(Tag::Item) => blocks.push(Block::default()),
                Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                    links.extend(blocks.pop().and_then(Block::alone));
                }
                // A list below an item's words leaves them alone.
                Event::Start(Tag::List(_)) | Event::End(TagEnd::List(_)) => {}
                Event::Start(Tag::Link { dest_url, .. }) => {
                    in_link = true;
                    if let Some(block) = blocks.last_mut() {
                        block.more |= block.link.is_some() || !block.text.trim().is_empty();
                        let kept = dest_url.len() <= URL_MAX_BYTES;
                        block.link = Some(if kept {
                            dest_url.into_string()
                        } else {
                            String::new()
                        });
                    }
                }
                Event::Text(text) => {
                    if let Some(block) = blocks.last_mut() {
                        block.write(&text);
                    }
                }
                Event::SoftBreak => {
                    if let Some(block) = blocks.last_mut() {
                        block.write("\n");
                    }
                }
                // Code, HTML, emphasis, a picture, a quote, a heading: the block holds more.
                _ => {
                    if let Some(block) = blocks.last_mut() {
                        block.more = true;
                    }
                }
            }
        }
        PanelLinks(links)
    }

    pub fn contains(&self, link: &Permalink) -> bool {
        self.0.contains(link)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
