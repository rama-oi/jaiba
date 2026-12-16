//! Serde tolerates unknown fields when reading. Do not silently drop them on save.
//! Check the authenticated input before any edits, without retaining its XML.

use quick_xml::{events::Event, Reader};

fn children(parent: &str) -> &'static str {
    match parent {
        "" => "KeePassFile",
        "KeePassFile" => "Meta Root",
        "Meta" => "Generator DatabaseName DatabaseNameChanged DatabaseDescription DatabaseDescriptionChanged DefaultUserName DefaultUserNameChanged MaintenanceHistoryDays Color MasterKeyChanged MasterKeyChangeRec MasterKeyChangeForce MemoryProtection CustomIcons RecycleBinEnabled RecycleBinUUID RecycleBinChanged EntryTemplatesGroup EntryTemplatesGroupChanged LastSelectedGroup LastTopVisibleGroup HistoryMaxItems HistoryMaxSize SettingsChanged CustomData",
        "MemoryProtection" => "ProtectTitle ProtectUserName ProtectPassword ProtectURL ProtectNotes",
        "CustomIcons" => "Icon",
        "Icon" => "UUID Name Data LastModificationTime",
        "CustomData" => "Item",
        "Item" => "Key Value LastModificationTime",
        "Root" => "Group DeletedObjects",
        "DeletedObjects" => "DeletedObject",
        "DeletedObject" => "UUID DeletionTime deletion_time",
        "Group" => "UUID Name Notes Tags IconID CustomIconUUID Times IsExpanded DefaultAutoTypeSequence EnableAutoType EnableSearching LastTopVisibleEntry CustomData PreviousParentGroup Group Entry",
        "Entry" => "UUID IconID CustomIconUUID ForegroundColor BackgroundColor OverrideURL Tags Times String Binary AutoType History CustomData QualityCheck PreviousParentGroup",
        "History" => "Entry",
        "String" | "Binary" => "Key Value",
        "AutoType" => "Enabled DataTransferObfuscation DefaultSequence Association",
        "Association" => "Window KeystrokeSequence",
        "Times" => "CreationTime LastModificationTime LastAccessTime ExpiryTime Expires UsageCount LocationChanged",
        _ => "",
    }
}

// Compare counts for collections that become maps or optional references. A duplicate
// key or dangling reference may already have disappeared from the parsed model.
#[derive(Default, PartialEq)]
pub(super) struct Counts {
    pub(super) fields: usize,
    pub(super) binaries: usize,
    pub(super) icons: usize,
    pub(super) icon_refs: usize,
    pub(super) items: usize,
    pub(super) deleted: usize,
}

pub(super) fn supported_xml(xml: &[u8], expected: Counts) -> bool {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack = Vec::<String>::new();
    let mut counts = Counts::default();
    // quick-xml can normalize a nonempty whitespace-only scalar to empty.
    let mut has_text = false;
    let mut nonblank = false;
    loop {
        let parent = stack.last().map(String::as_str).unwrap_or("");
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name();
                let Ok(tag) = std::str::from_utf8(name.as_ref()) else {
                    return false;
                };
                if !children(parent)
                    .split_ascii_whitespace()
                    .any(|allowed| allowed == tag)
                {
                    return false;
                }
                for attr in e.attributes() {
                    let Ok(attr) = attr else { return false };
                    if !matches!(
                        (parent, tag, attr.key.as_ref()),
                        ("String", "Value", b"Protected") | ("Binary", "Value", b"Ref")
                    ) {
                        return false;
                    }
                }
                match tag {
                    "String" => counts.fields += 1,
                    "Binary" => counts.binaries += 1,
                    "Icon" => counts.icons += 1,
                    "CustomIconUUID" => counts.icon_refs += 1,
                    "Item" => counts.items += 1,
                    "DeletedObject" => counts.deleted += 1,
                    _ => {}
                }
                has_text = false;
                nonblank = false;
                stack.push(tag.to_owned());
            }
            Ok(Event::End(_)) => {
                if children(parent).is_empty() && has_text && !nonblank {
                    return false;
                }
                has_text = false;
                nonblank = false;
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let text = t.as_ref();
                has_text |= !text.is_empty();
                nonblank |= !text.iter().all(u8::is_ascii_whitespace);
                if !children(parent).is_empty() && !text.iter().all(u8::is_ascii_whitespace) {
                    return false;
                }
                if parent == "DataTransferObfuscation" && !matches!(text, b"0" | b"1") {
                    return false;
                }
            }
            Ok(Event::GeneralRef(r)) if children(parent).is_empty() => {
                has_text = true;
                match r.resolve_char_ref() {
                    Ok(Some(ch)) => nonblank |= !ch.is_whitespace(),
                    Ok(None) => nonblank = true,
                    Err(_) => return false,
                }
            }
            Ok(Event::CData(t)) if children(parent).is_empty() => {
                has_text |= !t.is_empty();
                nonblank |= !t.as_ref().iter().all(u8::is_ascii_whitespace);
            }
            Ok(Event::Decl(_)) => {}
            Ok(Event::Eof) => break,
            _ => return false,
        }
    }
    counts == expected
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignore_nothing_outside_the_model() {
        let known=br#"<KeePassFile><Meta><DatabaseName>demo</DatabaseName></Meta><Root><Group><Entry><String><Key>test</Key><Value Protected="True">AA==</Value></String></Entry></Group></Root></KeePassFile>"#;
        assert!(supported_xml(
            known,
            Counts {
                fields: 1,
                ..Counts::default()
            }
        ));
        assert!(!supported_xml(known, Counts::default()));
        for xml in [
            "<KeePassFile><Meta><DatabaseName>   </DatabaseName></Meta></KeePassFile>",
            "<KeePassFile><Meta><PluginData/></Meta></KeePassFile>",
            "<KeePassFile><Root><Group><Entry extra='x'/></Group></Root></KeePassFile>",
            "<KeePassFile><Root><Group><Entry><History><Entry><Unknown/></Entry></History></Entry></Group></Root></KeePassFile>",
            "<KeePassFile><Meta><CustomData><Item><Value>lost</Value></Item></CustomData></Meta></KeePassFile>",
            "<KeePassFile><Meta><Binaries/></Meta></KeePassFile>",
            "<KeePassFile><Root><Group><Entry><Binary><Value Ref='42'/></Binary></Entry></Group></Root></KeePassFile>"
        ]{ assert!(!supported_xml(xml.as_bytes(),Counts::default())); }
    }
}
