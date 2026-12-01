use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolSchema>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    #[serde(default)]
    pub content: Vec<Part>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text { text: String },
    Image { tokens: u64 },
    Audio { tokens: u64 },
    Video { tokens: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct Budget {
    pub exact: bool,
    pub total_tokens: u64,
    pub components: Components,
    pub context_limit: u64,
    pub overflow_tokens: u64,
    pub fits: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Components {
    pub message_framing: u64,
    pub text: u64,
    pub multimodal: u64,
    pub tool_schemas: u64,
    pub uncertainty_margin: u64,
}

pub trait Tokenizer {
    fn count(&self, text: &str) -> Result<u64, String>;
    fn exact(&self) -> bool {
        false
    }
}

/// Deterministic upper estimate: one token per four UTF-8 bytes, rounded up,
/// plus one token for each non-ASCII scalar to cover byte-fallback tokenizers.
pub struct ConservativeTokenizer;
impl Tokenizer for ConservativeTokenizer {
    fn count(&self, text: &str) -> Result<u64, String> {
        let bytes = u64::try_from(text.len()).map_err(|_| "text length overflow".to_string())?;
        let ascii = u64::try_from(text.chars().filter(|c| !c.is_ascii()).count())
            .map_err(|_| "text length overflow".to_string())?;
        bytes
            .checked_add(3)
            .and_then(|n| Some(n / 4))
            .and_then(|n| n.checked_add(ascii))
            .ok_or_else(|| "token count overflow".to_string())
    }
}

pub struct ExactTokenizer<F>(pub F);
impl<F: Fn(&str) -> Result<u64, String>> Tokenizer for ExactTokenizer<F> {
    fn count(&self, text: &str) -> Result<u64, String> {
        (self.0)(text)
    }
    fn exact(&self) -> bool {
        true
    }
}

fn add(a: &mut u64, b: u64) -> Result<(), String> {
    *a = a
        .checked_add(b)
        .ok_or_else(|| "token total overflow".to_string())?;
    Ok(())
}

pub fn budget(
    request: &Request,
    context_limit: u64,
    tokenizer: &impl Tokenizer,
) -> Result<Budget, String> {
    let mut c = Components {
        message_framing: 0,
        text: 0,
        multimodal: 0,
        tool_schemas: 0,
        uncertainty_margin: 0,
    };
    for message in &request.messages {
        add(&mut c.message_framing, 4)?;
        for s in [
            &message.role,
            message.name.as_deref().unwrap_or(""),
            message.tool_call_id.as_deref().unwrap_or(""),
        ] {
            add(&mut c.message_framing, tokenizer.count(s)?)?;
        }
        for part in &message.content {
            match part {
                Part::Text { text } => add(&mut c.text, tokenizer.count(text)?)?,
                Part::Image { tokens } | Part::Audio { tokens } | Part::Video { tokens } => {
                    add(&mut c.multimodal, *tokens)?
                }
            }
        }
    }
    for tool in &request.tools {
        let serialized = serde_json::to_string(&tool.parameters).map_err(|e| e.to_string())?;
        add(&mut c.tool_schemas, tokenizer.count(&tool.name)?)?;
        add(&mut c.tool_schemas, tokenizer.count(&tool.description)?)?;
        add(&mut c.tool_schemas, tokenizer.count(&serialized)?)?;
    }
    let subtotal = c
        .message_framing
        .checked_add(c.text)
        .and_then(|n| n.checked_add(c.multimodal))
        .and_then(|n| n.checked_add(c.tool_schemas))
        .ok_or_else(|| "token total overflow".to_string())?;
    if !tokenizer.exact() {
        c.uncertainty_margin = subtotal / 4 + u64::from(subtotal % 4 != 0);
    }
    let total_tokens = subtotal
        .checked_add(c.uncertainty_margin)
        .ok_or_else(|| "token total overflow".to_string())?;
    Ok(Budget {
        exact: tokenizer.exact(),
        total_tokens,
        components: c,
        context_limit,
        overflow_tokens: total_tokens.saturating_sub(context_limit),
        fits: total_tokens <= context_limit,
    })
}

pub fn parse_request(value: Value) -> Result<Request, String> {
    serde_json::from_value(value).map_err(|e| e.to_string())
}
