//! UI Automation, as small safe calls: one cached walk of a window, live
//! re-reads of one element, and the control patterns likh presses with.
#![allow(unsafe_code)]

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, Interface};

use crate::geometry::Rect;
use crate::targets::State;

pub struct Uia {
    automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    interactive: IUIAutomationCondition,
    with_context: IUIAutomationCondition,
}

#[derive(Clone)]
pub struct El(IUIAutomationElement);

/// What one read of an element says.
#[derive(Clone, Debug, Default)]
pub struct Props {
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub rect: Rect,
    pub enabled: bool,
    pub password: bool,
    pub focused: bool,
    pub offscreen: bool,
    pub pid: u32,
    pub editable_value: bool,
    pub state: State,
}

const INTERACTIVE: &[UIA_CONTROLTYPE_ID] = &[
    UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId,
    UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId,
    UIA_ListItemControlTypeId,
    UIA_MenuItemControlTypeId,
    UIA_RadioButtonControlTypeId,
    UIA_SliderControlTypeId,
    UIA_SpinnerControlTypeId,
    UIA_TabItemControlTypeId,
    UIA_TreeItemControlTypeId,
    UIA_DataItemControlTypeId,
    UIA_SplitButtonControlTypeId,
    UIA_DocumentControlTypeId,
];

const CONTEXT: &[UIA_CONTROLTYPE_ID] = &[UIA_TextControlTypeId, UIA_ImageControlTypeId, UIA_HeaderItemControlTypeId];

const CACHED: &[UIA_PROPERTY_ID] = &[
    UIA_NamePropertyId,
    UIA_ControlTypePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_AutomationIdPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_ProcessIdPropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
];

fn text(b: windows::core::Result<BSTR>) -> String {
    b.map(|s| s.to_string()).unwrap_or_default()
}

fn rect(r: windows::core::Result<RECT>) -> Rect {
    r.map(|r| Rect::new(f64::from(r.left), f64::from(r.top), f64::from(r.right - r.left), f64::from(r.bottom - r.top)))
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))
}

fn flag(v: windows::core::Result<VARIANT>) -> bool {
    v.ok().and_then(|v| bool::try_from(&v).ok()).unwrap_or(false)
}

/// An enum property. None when the control doesn't support it (UIA answers
/// with its "not supported" object, which isn't a number).
fn number(v: windows::core::Result<VARIANT>) -> Option<i32> {
    v.ok().and_then(|v| i32::try_from(&v).ok())
}

/// Expanded/collapsed (a leaf node is neither), on/off, selected.
fn state(expand: Option<i32>, toggle: Option<i32>, selected: bool) -> State {
    State {
        expanded: match expand {
            Some(0) => Some(false),
            Some(1 | 2) => Some(true),
            _ => None,
        },
        checked: match toggle {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        selected,
    }
}

fn any_of(automation: &IUIAutomation, types: &[UIA_CONTROLTYPE_ID]) -> windows::core::Result<IUIAutomationCondition> {
    // SAFETY: COM calls on a live IUIAutomation; each VARIANT outlives the call that reads it.
    unsafe {
        let mut condition: Option<IUIAutomationCondition> = None;
        for t in types {
            let one = automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(t.0))?;
            condition = Some(match condition {
                Some(c) => automation.CreateOrCondition(&c, &one)?,
                None => one,
            });
        }
        match condition {
            Some(c) => Ok(c),
            None => automation.CreateFalseCondition(),
        }
    }
}

impl Uia {
    pub fn new() -> Result<Uia, String> {
        super::win32::com_init();
        let fail = |e: windows::core::Error| format!("Windows UI Automation isn't available: {e}");
        // SAFETY: COM is initialised on this thread; every interface is
        // owned and released by its Rust wrapper.
        unsafe {
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .map_err(fail)?;
            // A hung app must not hang likh: cap every cross-process call.
            if let Ok(a2) = automation.cast::<IUIAutomation2>() {
                let _ = a2.SetConnectionTimeout(2000);
                let _ = a2.SetTransactionTimeout(3000);
            }
            let cache = automation.CreateCacheRequest().map_err(fail)?;
            for p in CACHED {
                cache.AddProperty(*p).map_err(fail)?;
            }
            cache.SetTreeScope(TreeScope_Element).map_err(fail)?;
            let interactive = any_of(&automation, INTERACTIVE).map_err(fail)?;
            let context = any_of(&automation, CONTEXT).map_err(fail)?;
            let with_context = automation.CreateOrCondition(&interactive, &context).map_err(fail)?;
            Ok(Uia { automation, cache, interactive, with_context })
        }
    }

    pub fn element_of_window(&self, h: HWND) -> Result<El, String> {
        // SAFETY: h is a window handle; UIA validates it.
        unsafe { self.automation.ElementFromHandle(h) }
            .map(El)
            .map_err(|e| format!("the window didn't answer UI Automation: {e}"))
    }

    /// Every listed control under `root`, read in one cached round trip.
    pub fn walk(&self, root: &El, context: bool, budget: usize) -> Result<(Vec<(El, Props)>, bool), String> {
        let condition = if context { &self.with_context } else { &self.interactive };
        // SAFETY: COM calls on live interfaces; indices stay below Length.
        unsafe {
            let found = root
                .0
                .FindAllBuildCache(TreeScope_Descendants, condition, &self.cache)
                .map_err(|e| format!("the window didn't list its controls: {e}"))?;
            let n = usize::try_from(found.Length().unwrap_or(0)).unwrap_or(0);
            let mut out = Vec::with_capacity(n.min(budget));
            for i in 0..n.min(budget) {
                if let Ok(e) = found.GetElement(i as i32) {
                    let props = cached(&e);
                    out.push((El(e), props));
                }
            }
            Ok((out, n > budget))
        }
    }

    /// A live read, everything in one cross-process call. None when the element is gone.
    pub fn read(&self, e: &El) -> Option<Props> {
        // SAFETY: a live read on a held element; a dead one errors.
        unsafe { e.0.BuildUpdatedCache(&self.cache) }.ok().map(|now| cached(&now)).filter(|p| p.pid != 0)
    }

    pub fn focused(&self) -> Result<Option<El>, String> {
        // SAFETY: plain COM call.
        match unsafe { self.automation.GetFocusedElement() } {
            Ok(e) => Ok(Some(El(e))),
            Err(e) if e.code().0 == UIA_E_ELEMENTNOTAVAILABLE as i32 => Ok(None),
            Err(e) => Err(format!("Windows didn't say what has focus: {e}")),
        }
    }

    /// Walk up to `levels` parents for one that scrolls.
    pub fn scrollable_ancestor(&self, e: &El, levels: usize) -> Option<IUIAutomationScrollPattern> {
        // SAFETY: COM calls on live interfaces.
        unsafe {
            let walker = self.automation.ControlViewWalker().ok()?;
            let mut current = e.0.clone();
            for _ in 0..=levels {
                if let Ok(p) = current.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) {
                    return Some(p);
                }
                let parent = walker.GetParentElement(&current).ok()?;
                if parent.CurrentControlType().ok() == Some(UIA_WindowControlTypeId)
                    && parent.CurrentNativeWindowHandle().is_ok_and(|h| !h.0.is_null())
                {
                    return parent.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId).ok();
                }
                current = parent;
            }
            None
        }
    }
}

fn cached(e: &IUIAutomationElement) -> Props {
    // SAFETY: cached reads on an element built with this cache request.
    unsafe {
        Props {
            control_type: e.CachedControlType().map(|t| t.0).unwrap_or(0),
            name: text(e.CachedName()),
            automation_id: text(e.CachedAutomationId()),
            rect: rect(e.CachedBoundingRectangle()),
            enabled: e.CachedIsEnabled().is_ok_and(|b| b.as_bool()),
            password: e.CachedIsPassword().is_ok_and(|b| b.as_bool()),
            focused: e.CachedHasKeyboardFocus().is_ok_and(|b| b.as_bool()),
            offscreen: flag(e.GetCachedPropertyValue(UIA_IsOffscreenPropertyId)),
            pid: e.CachedProcessId().map(|p| p as u32).unwrap_or(0),
            editable_value: flag(e.GetCachedPropertyValue(UIA_IsValuePatternAvailablePropertyId))
                && !flag(e.GetCachedPropertyValue(UIA_ValueIsReadOnlyPropertyId)),
            state: state(
                number(e.GetCachedPropertyValue(UIA_ExpandCollapseExpandCollapseStatePropertyId)),
                number(e.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId)),
                flag(e.GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId)),
            ),
        }
    }
}

pub const BUTTON: i32 = UIA_ButtonControlTypeId.0;
pub const CHECKBOX: i32 = UIA_CheckBoxControlTypeId.0;
pub const COMBOBOX: i32 = UIA_ComboBoxControlTypeId.0;
pub const EDIT: i32 = UIA_EditControlTypeId.0;
pub const HYPERLINK: i32 = UIA_HyperlinkControlTypeId.0;
pub const LISTITEM: i32 = UIA_ListItemControlTypeId.0;
pub const MENUITEM: i32 = UIA_MenuItemControlTypeId.0;
pub const RADIO: i32 = UIA_RadioButtonControlTypeId.0;
pub const SLIDER: i32 = UIA_SliderControlTypeId.0;
pub const SPINNER: i32 = UIA_SpinnerControlTypeId.0;
pub const TABITEM: i32 = UIA_TabItemControlTypeId.0;
pub const TREEITEM: i32 = UIA_TreeItemControlTypeId.0;
pub const DATAITEM: i32 = UIA_DataItemControlTypeId.0;
pub const SPLITBUTTON: i32 = UIA_SplitButtonControlTypeId.0;
pub const DOCUMENT: i32 = UIA_DocumentControlTypeId.0;
pub const TEXT: i32 = UIA_TextControlTypeId.0;
pub const IMAGE: i32 = UIA_ImageControlTypeId.0;
pub const HEADERITEM: i32 = UIA_HeaderItemControlTypeId.0;

impl El {
    /// The value of a field that isn't a password field. Checked here too,
    /// so no caller can read a password by mistake.
    pub fn value(&self) -> Option<String> {
        // SAFETY: live reads on a held element.
        unsafe {
            if self.0.CurrentIsPassword().map_or(true, |b| b.as_bool()) {
                return None;
            }
            let v = self.0.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            v.CurrentValue().ok().map(|b| b.to_string())
        }
    }

    pub fn can_invoke(&self) -> bool {
        // SAFETY: pattern queries only.
        unsafe {
            self.0.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok()
                || self.0.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).is_ok()
                || self.0.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok()
                || self.0.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).is_ok()
                || self.legacy_default().is_some()
        }
    }

    fn legacy_default(&self) -> Option<IUIAutomationLegacyIAccessiblePattern> {
        // SAFETY: pattern query and one read.
        unsafe {
            let p = self
                .0
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                .ok()?;
            let action = p.CurrentDefaultAction().ok()?;
            (!action.is_empty()).then_some(p)
        }
    }

    /// The control's own action, most specific first. Ok(None) when it has none.
    pub fn invoke(&self) -> Result<Option<&'static str>, String> {
        let fail = |e: windows::core::Error| format!("the control refused: {e}");
        // SAFETY: pattern calls on a held element.
        unsafe {
            if let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                p.Invoke().map_err(fail)?;
                return Ok(Some("UI Automation Invoke"));
            }
            if let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                p.Toggle().map_err(fail)?;
                return Ok(Some("UI Automation Toggle"));
            }
            if let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                p.Select().map_err(fail)?;
                return Ok(Some("UI Automation Select"));
            }
            if let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            {
                let state = p.CurrentExpandCollapseState().map_err(fail)?;
                if state == ExpandCollapseState_Collapsed || state == ExpandCollapseState_PartiallyExpanded {
                    p.Expand().map_err(fail)?;
                } else {
                    p.Collapse().map_err(fail)?;
                }
                return Ok(Some("UI Automation ExpandCollapse"));
            }
            if let Some(p) = self.legacy_default() {
                p.DoDefaultAction().map_err(fail)?;
                return Ok(Some("Active Accessibility default action"));
            }
            Ok(None)
        }
    }

    /// Ok(false) when the control has no writable value.
    pub fn set_value(&self, text: &str) -> Result<bool, String> {
        // SAFETY: pattern calls on a held element; the BSTR outlives the call.
        unsafe {
            let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) else {
                return Ok(false);
            };
            if p.CurrentIsReadOnly().map_or(true, |r| r.as_bool()) {
                return Ok(false);
            }
            p.SetValue(&BSTR::from(text)).map_err(|e| format!("the field refused the text: {e}"))?;
            Ok(true)
        }
    }

    pub fn set_expanded(&self, open: bool) -> Result<Option<&'static str>, String> {
        let fail = |e: windows::core::Error| format!("the control refused: {e}");
        // SAFETY: pattern calls on a held element.
        unsafe {
            let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            else {
                return Ok(None);
            };
            if matches!(p.CurrentExpandCollapseState(), Ok(s) if s == ExpandCollapseState_LeafNode) {
                return Err("it has nothing inside to open".into());
            }
            if open { p.Expand() } else { p.Collapse() }.map_err(fail)?;
            Ok(Some("UI Automation ExpandCollapse"))
        }
    }

    /// A slider or spinner's value, inside its own range.
    pub fn set_number(&self, n: f64) -> Result<Option<&'static str>, String> {
        let fail = |e: windows::core::Error| format!("the control refused: {e}");
        // SAFETY: pattern calls on a held element.
        unsafe {
            let Ok(p) = self.0.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) else {
                return Ok(None);
            };
            if p.CurrentIsReadOnly().map_or(true, |r| r.as_bool()) {
                return Ok(None);
            }
            let (min, max) = (p.CurrentMinimum().map_err(fail)?, p.CurrentMaximum().map_err(fail)?);
            if !(min..=max).contains(&n) {
                return Err(format!("it takes {min} to {max}"));
            }
            p.SetValue(n).map_err(fail)?;
            Ok(Some("UI Automation RangeValue"))
        }
    }

    pub fn set_focus(&self) -> Result<(), String> {
        // SAFETY: plain COM call.
        unsafe { self.0.SetFocus() }.map_err(|e| format!("the control didn't take focus: {e}"))
    }
}

/// Scroll by small steps (vertical or horizontal) with a ScrollPattern.
pub fn scroll_by(p: &IUIAutomationScrollPattern, up_or_left: bool, horizontal: bool, steps: u32) -> Result<(), String> {
    let amount = if up_or_left { ScrollAmount_SmallDecrement } else { ScrollAmount_SmallIncrement };
    for _ in 0..steps {
        // SAFETY: pattern call on a live pattern.
        let r = unsafe {
            if horizontal { p.Scroll(amount, ScrollAmount_NoAmount) } else { p.Scroll(ScrollAmount_NoAmount, amount) }
        };
        r.map_err(|e| format!("the list didn't scroll: {e}"))?;
    }
    Ok(())
}
