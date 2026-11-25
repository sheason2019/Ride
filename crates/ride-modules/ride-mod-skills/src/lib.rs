//! The skills extension: real project-instruction reading, moved whole out of
//! the old shared core's `docs.rs` and `ride-std-machine/src/tools/instructions.rs`.
//! It contributes the rules to the system prompt, offers the `instructions`
//! tool with its full schema, and answers only that one tool — every other
//! call passes down the onion untouched.

mod docs;
mod instructions;

use crate::ride::std_protocol::ext::{
    InstructionFrame, InstructionSection, ToolCatalogFrame, ToolExecuteFrame,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/protocol.wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-skills/skills-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SkillsComponent;

impl exports::ride::kernel::ride_network_guest::Guest for SkillsComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::instruction" => instruction(ctx).await,
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            other => Err(format!("ride-mod-skills does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for SkillsComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(SkillsComponent);

fn instructions_spec() -> ToolSpec {
    let schema = schemars::schema_for!(instructions::InstructionsInput);
    ToolSpec {
        name: instructions::INSTRUCTIONS_TOOL.into(),
        description: instructions::DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schemars::schema::Schema::Object(schema.schema))
            .expect("a JSON schema is serializable"),
        display: Some(ToolDisplayMeta {
            verb: Some("instructions".into()),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

async fn instruction(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    // Read before handing the frame down: this work is synchronous.
    let section = instructions::instructions(None).ok().map(|blocks| {
        let text = blocks
            .into_iter()
            .map(|block| match block {
                ContentBlock::Text(text) => text,
                other => serde_json::to_string(&other).unwrap_or_default(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        InstructionSection {
            id: "skills".into(),
            priority: 30,
            content: format!("## 本机规则与技能\n{text}"),
        }
    });
    ctx.next().await?;
    let frame_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: InstructionFrame =
        serde_json::from_slice(&frame_wire).map_err(|err| err.to_string())?;
    if let Some(section) = section {
        frame.sections.push(section);
    }
    let encoded_frame = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded_frame.as_slice());
    Ok(())
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let frame_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&frame_wire).map_err(|err| err.to_string())?;
    if !frame.subagent && !frame.specs.iter().any(|spec| spec.name == "instructions") {
        frame.specs.push(instructions_spec());
    }
    let encoded_frame = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded_frame.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let mut frame: ToolExecuteFrame =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if frame.tool_name != instructions::INSTRUCTIONS_TOOL {
        // Not ours: the next listener owns it. Never claim the whole chain.
        return ctx.next().await;
    }
    let input: instructions::InstructionsInput = serde_json::from_str(&frame.arguments_json)
        .map_err(|err| format!("invalid instructions arguments: {err}"))?;
    let cwd = input.cwd.map(std::path::PathBuf::from);
    match instructions::instructions(cwd) {
        Ok(content) => {
            frame.content_json = serde_json::to_string(&content).map_err(|err| err.to_string())?;
            frame.handled = true;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(err)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
    }
    let bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}
