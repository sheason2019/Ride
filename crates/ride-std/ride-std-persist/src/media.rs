//! The content-addressed media naming and magic-byte sniffing a conversation
//! row uses: the bytes behind a picture live as a file named by its hash, and
//! a document row names the file, never the bytes.

use crate::ride::std_provider::types::{ContentBlock, ImageSource, ToolResultBlock};

/// The blocks with every inline image bytes taken out: what the document keeps
/// is a reference, and a picture that would otherwise be copied by every side
/// that reads the conversation never reaches it.
pub fn drop_inline_images(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    fn drop_result(block: &ToolResultBlock) -> Option<ToolResultBlock> {
        match block {
            ToolResultBlock::Image(ImageSource::Base64(_)) => None,
            other => Some(other.clone()),
        }
    }

    fn drop(block: &ContentBlock) -> Option<ContentBlock> {
        match block {
            ContentBlock::Image(ImageSource::Base64(_)) => None,
            ContentBlock::ToolResult(result) => {
                let mut kept = result.clone();
                kept.content.retain(|block| drop_result(block).is_some());
                Some(ContentBlock::ToolResult(kept))
            }
            other => Some(other.clone()),
        }
    }

    blocks.iter().filter_map(drop).collect()
}
