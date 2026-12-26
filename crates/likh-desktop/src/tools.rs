//! The tool specs Codex sees, as dynamic tools:
//! `{type: "function", name, description, inputSchema}`.

use serde_json::{Value, json};

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}

pub fn specs() -> Vec<Value> {
    let num = json!({"type": "number"});
    let text = json!({"type": "string"});
    vec![
        tool(
            "desktop_observe",
            "Read the window in front, or another app's (app): its title, the displays, the other open apps, and \
             its controls, one per line: `id role \"name\" = \"value\" states x,y wxh`. A window that lists little \
             (games, 3D editors, canvases) comes with a picture. Read-only and quick. desktop_do already returns \
             what changed: don't look again after it. Password fields are never read. Positions are logical pixels \
             from the primary display's top-left.",
            json!({
                "app": {"type": "string", "description": "Another open app, by name. It stays behind; the next steps use its controls there, and ask first."},
                "query": {"type": "string", "description": "Only controls whose name, role or value contains this."},
                "include_text": {"type": "boolean", "description": "Also list static text, headings and images."},
                "max_targets": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Default 80."},
            }),
            &[],
        ),
        tool(
            "desktop_screenshot",
            "A picture of the window in front, or of the area around one target. Only when the controls don't \
             answer the question. Password fields are blacked out.",
            json!({"target": {"type": "string", "description": "A target id."}}),
            &[],
        ),
        tool(
            "desktop_do",
            "Do things in the window in front: 1 to 12 steps, in order, in one call. Send every step you already \
             know, not one at a time: each call costs the person seconds. No need to observe first when you can \
             name the controls: [{do:open,app:\"Notes\"},{do:click,target:\"New note\"},{do:type,text:\"Milk\"}]. \
             A named control is waited for, so steps can cross pages and dialogs. It stops at the first step that \
             can't run, says which ones did, and returns what changed on screen: check that before saying it's done.\n\
             click: target, or x,y; also ticks a box or flips a switch. button, clicks (2 opens or selects a word, 3 a line), keys held meanwhile (\"shift\").\n\
             move: the pointer onto target or x,y, for menus that open on hover.\n\
             type: text into target, or the focused field. replace sets the whole field. Never passwords.\n\
             key: keys like \"enter\", \"ctrl+t\", \"alt+left\" (cmd on a Mac); repeat; seconds holds them down (\"w\" to walk); target focuses first. The app's shortcuts are the fastest way.\n\
             menu: path in the Mac menu bar, like \"File > Export\". A wrong name returns the real ones.\n\
             scroll: direction, amount 1-15, on target, x,y or the window. For the very top or bottom use key ctrl+home or ctrl+end (cmd+up, cmd+down).\n\
             set: expanded opens or closes a menu, tree node or combo box; value moves a slider.\n\
             drag: target or x,y to to_target or to_x,to_y; button, keys.\n\
             open: app by name (also brings it forward), or an http(s) url.\n\
             wait: until target is there, up to 10 s.\n\
             picture:true when x,y are pixels in the last picture; then target says what's there.\n\
             likh itself asks the person before what can't be taken back (send, delete, buy, install). For a message \
             to one person, put their name, as the user said it, in to on the step that sends it.",
            json!({
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 12,
                    "items": {
                        "type": "object",
                        "properties": {
                            "do": {"type": "string", "enum": ["click", "move", "type", "key", "menu", "scroll", "set", "drag", "open", "wait"]},
                            "target": {"type": "string", "description": "A control's visible name (\"Compose\", \"Search field\"), or its id from the last look when names repeat. With x,y: what is there."},
                            "text": {"type": "string", "maxLength": 2000},
                            "keys": text,
                            "seconds": {"type": "number", "maximum": 10},
                            "path": text,
                            "app": text,
                            "url": text,
                            "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                            "amount": {"type": "integer", "minimum": 1, "maximum": 15},
                            "replace": {"type": "boolean"},
                            "to": {"type": "string", "description": "Who the message goes to."},
                            "button": {"type": "string", "enum": ["left", "right", "middle"]},
                            "clicks": {"type": "integer", "minimum": 1, "maximum": 3},
                            "repeat": {"type": "integer", "minimum": 1, "maximum": 20},
                            "expanded": {"type": "boolean"},
                            "value": num,
                            "picture": {"type": "boolean"},
                            "x": num,
                            "y": num,
                            "to_target": text,
                            "to_x": num,
                            "to_y": num,
                        },
                        "required": ["do"],
                        "additionalProperties": false,
                    },
                },
            }),
            &["steps"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_a_codex_dynamic_function_with_a_closed_schema() {
        let specs = specs();
        let names: Vec<&str> = specs.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["desktop_observe", "desktop_screenshot", "desktop_do"]);
        for t in &specs {
            assert_eq!(t["type"], "function");
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 40));
            let schema = &t["inputSchema"];
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            for req in schema["required"].as_array().into_iter().flatten() {
                let key = req.as_str().unwrap_or_default();
                assert!(schema["properties"].get(key).is_some(), "{key} required but not a property");
            }
        }
        // The whole tool list stays small: it rides along on every turn.
        let size = serde_json::to_string(&specs).map(|s| s.len()).unwrap_or(usize::MAX);
        assert!(size < 6000, "{size} bytes");
    }

    /// Every argument a step takes is in the schema, and nothing else is: the
    /// model can't be offered an argument the parser refuses.
    #[test]
    fn the_steps_schema_and_the_parser_agree() {
        let specs = specs();
        let steps = &specs[2]["inputSchema"]["properties"]["steps"]["items"];
        let offered: Vec<&str> =
            steps["properties"].as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect();
        let whole = json!({"steps": [
            {"do": "click", "target": "a", "button": "left", "clicks": 1},
            {"do": "type", "target": "a", "text": "b", "replace": true},
            {"do": "key", "keys": "tab", "target": "a", "repeat": 2, "to": "Sam"},
            {"do": "scroll", "direction": "down", "amount": 3, "x": 1, "y": 2},
            {"do": "set", "target": "a", "expanded": true},
            {"do": "set", "target": "a", "value": 4},
            {"do": "drag", "target": "a", "to_x": 1, "to_y": 2},
            {"do": "drag", "x": 1, "y": 2, "to_target": "b"},
            {"do": "open", "app": "Notes"},
            {"do": "open", "url": "https://example.com"},
            {"do": "wait", "target": "a"},
            {"do": "move", "target": "a"},
            {"do": "menu", "path": "File > Export"},
            {"do": "key", "keys": "w", "seconds": 1.5},
            {"do": "click", "target": "Play", "x": 1, "y": 2, "picture": true, "keys": "shift"},
        ]});
        for step in whole["steps"].as_array().into_iter().flatten() {
            assert_eq!(crate::Run::parse(&json!({"steps": [step]})).err(), None, "{step}");
        }
        let used: std::collections::BTreeSet<&str> = whole["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .flat_map(|s| s.keys().map(String::as_str))
            .collect();
        assert_eq!(used, offered.into_iter().collect());
    }
}
