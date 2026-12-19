#![allow(unsafe_code)]
use crate::support;
use gary_wm_types::{Pid, Point, Size};
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue as CfAxValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize, Type,
};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};

pub use crate::spi::ax_private::{
    is_27_3_or_later, is_trusted_standard, needs_protection_override, os_version, window_number,
};

/// Returns whether this process is trusted for Accessibility (all applications on macOS 27.3+).
#[must_use]
pub fn is_process_trusted() -> bool {
    crate::spi::ax_private::is_process_trusted()
}

/// Returns whether this process is trusted for Accessibility (all applications on macOS 27.3+).
#[must_use]
pub fn is_trusted() -> bool {
    is_process_trusted()
}
macro_rules! ax_errors {
    ($($v:ident = $c:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum AxError { $($v,)+ Unknown(i32) }
        impl AxError {
            pub const NAMED: [Self; 15] = [$(Self::$v,)+];
            pub fn from_code(c: i32) -> Result<(), Self> {
                match c { 0 => Ok(()), $($c => Err(Self::$v),)+ o => Err(Self::Unknown(o)) }
            }
            #[must_use]
            pub const fn code(self) -> i32 { match self { $(Self::$v => $c,)+ Self::Unknown(c) => c } }
            #[must_use]
            pub fn is_invalid_element(self) -> bool { self == Self::InvalidUiElement }
            #[must_use]
            pub fn is_unsupported(self) -> bool { matches!(self, Self::AttributeUnsupported | Self::NotImplemented) }
        }
    };
}
ax_errors! {
    Failure = -25200; IllegalArgument = -25201; InvalidUiElement = -25202;
    InvalidUiElementObserver = -25203; CannotComplete = -25204; AttributeUnsupported = -25205;
    ActionUnsupported = -25206; NotificationUnsupported = -25207; NotImplemented = -25208;
    NotificationAlreadyRegistered = -25209; NotificationNotRegistered = -25210; ApiDisabled = -25211;
    NoValue = -25212; ParameterizedAttributeUnsupported = -25213; NotEnoughPrecision = -25214;
}
err_impl! { AxError => |s, f| write!(f, "AXError ({})", s.code()); }

macro_rules! vocab {
    ($name:ident { $($v:ident => $t:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($v,)+ }
        impl $name {
            #[must_use]
            pub const fn name(self) -> &'static str { match self { $(Self::$v => $t,)+ } }
            #[must_use]
            pub fn from_name(s: &str) -> Option<Self> { match s { $($t => Some(Self::$v),)+ _ => None } }
        }
    };
}
vocab!(Attribute {
    Windows => "AXWindows", MainWindow => "AXMainWindow", FocusedWindow => "AXFocusedWindow",
    FocusedUiElement => "AXFocusedUIElement", Frontmost => "AXFrontmost",
    ManualAccessibility => "AXManualAccessibility",
    Position => "AXPosition", Size => "AXSize", Title => "AXTitle", Subrole => "AXSubrole",
    Minimized => "AXMinimized", Main => "AXMain", Focused => "AXFocused", Hidden => "AXHidden",
    EnhancedUserInterface => "AXEnhancedUserInterface", CloseButton => "AXCloseButton",
    MinimizeButton => "AXMinimizeButton", FullScreenButton => "AXFullScreenButton",
    Enabled => "AXEnabled",
});
vocab!(Action { Raise => "AXRaise", Press => "AXPress" });

#[derive(Clone)]
pub struct AxElement(CFRetained<AXUIElement>);
// SAFETY: AXUIElementRef is an immutable thread-safe CoreFoundation object.
unsafe impl Send for AxElement {}
// SAFETY: as above.
unsafe impl Sync for AxElement {}
impl PartialEq for AxElement {
    fn eq(&self, o: &Self) -> bool {
        &*self.0 as &CFType == &*o.0 as &CFType
    }
}
impl Eq for AxElement {}
impl std::fmt::Debug for AxElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AxElement")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MessagingTimeout(f32);
impl MessagingTimeout {
    pub const FRAME: Self = Self(1.0);
    pub const QUICK: Self = Self(0.25);
    #[must_use]
    pub fn from_secs(s: f32) -> Option<Self> {
        (s.is_finite() && s > 0.0).then_some(Self(s))
    }
    #[must_use]
    pub fn as_secs(self) -> f32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttributeValue {
    String(String),
    Bool(bool),
    Number(f64),
    Element(AxElement),
    Array(Vec<AttributeValue>),
    Unsupported,
}
impl AttributeValue {
    #[must_use]
    pub fn as_string(&self) -> Option<&str> {
        if let Self::String(s) = self {
            Some(s)
        } else {
            None
        }
    }
    #[must_use]
    pub fn as_element(&self) -> Option<&AxElement> {
        if let Self::Element(e) = self {
            Some(e)
        } else {
            None
        }
    }
    fn decode(v: &CFType) -> Self {
        if let Some(e) = v.downcast_ref::<AXUIElement>() {
            Self::Element(AxElement(e.retain()))
        } else if let Some(s) = support::cf_as_str(v) {
            Self::String(s)
        } else if let Some(b) = v.downcast_ref::<CFBoolean>() {
            Self::Bool(b.as_bool())
        } else if let Some(n) = v.downcast_ref::<CFNumber>() {
            n.as_f64().map_or(Self::Unsupported, Self::Number)
        } else if let Some(arr) = v.downcast_ref::<CFArray>() {
            // SAFETY: AX attribute array holds CFType objects.
            let items = unsafe { support::cf_array_items(arr) };
            Self::Array(items.iter().map(|x| Self::decode(x)).collect())
        } else {
            Self::Unsupported
        }
    }
}

fn decode_multi_item(item: &CFType) -> Result<Option<AttributeValue>, AxError> {
    if let Some(av) = item.downcast_ref::<CfAxValue>() {
        // SAFETY: live `AXValue`; type 5 carries an `AXError` (`i32`).
        let is_err = unsafe { av.r#type().0 == 5 };
        if is_err {
            let mut c = 0i32;
            // SAFETY: type 5 verified above; `c` is a local `i32` out-pointer.
            if unsafe { av.value(AXValueType(5), NonNull::from(&mut c).cast()) }
                && AxError::from_code(c) == Err(AxError::InvalidUiElement)
            {
                return Err(AxError::InvalidUiElement);
            }
            return Ok(None);
        }
    }
    Ok(Some(AttributeValue::decode(item)))
}

#[derive(Clone, Copy)]
pub struct AxElementRef<'a>(NonNull<AXUIElement>, PhantomData<&'a AxElement>);
impl AxElementRef<'_> {
    /// # Safety
    /// Returned pointer is valid only while the borrowed `AxElement` lives.
    #[must_use]
    pub(crate) unsafe fn as_ptr(self) -> *const c_void {
        self.0.as_ptr().cast_const().cast()
    }
}

fn res(code: AXError) -> Result<(), AxError> {
    AxError::from_code(code.0)
}
impl AxElement {
    #[must_use]
    pub fn application(pid: Pid) -> Self {
        // SAFETY: `AXUIElementCreateApplication` accepts any pid and returns +1 element.
        Self(unsafe { AXUIElement::new_application(pid.get()) })
    }
    #[must_use]
    pub fn raw_ref(&self) -> AxElementRef<'_> {
        AxElementRef(CFRetained::as_ptr(&self.0), PhantomData)
    }
    pub fn set_messaging_timeout(&self, t: MessagingTimeout) -> Result<(), AxError> {
        // SAFETY: live element and positive finite timeout.
        res(unsafe { self.0.set_messaging_timeout(t.as_secs()) })
    }
    pub fn attribute(&self, attr: Attribute) -> Result<AttributeValue, AxError> {
        let (name, mut raw) = (CFString::from_str(attr.name()), ptr::null::<CFType>());
        // SAFETY: valid out-pointer; Copy call transfers +1 CFType on success.
        res(unsafe { self.0.copy_attribute_value(&name, NonNull::from(&mut raw)) })?;
        let raw = NonNull::new(raw.cast_mut()).ok_or(AxError::NoValue)?;
        // SAFETY: +1 retained CFType returned by Copy call.
        let val = unsafe { CFRetained::from_raw(raw) };
        Ok(AttributeValue::decode(&val))
    }
    pub fn string(&self, a: Attribute) -> Result<Option<String>, AxError> {
        self.attribute(a).map(|v| v.as_string().map(str::to_owned))
    }
    pub fn bool(&self, a: Attribute) -> Result<Option<bool>, AxError> {
        self.attribute(a).map(|v| match v {
            AttributeValue::Bool(b) => Some(b),
            AttributeValue::Number(n) => support::exact_bool(n),
            _ => None,
        })
    }
    pub fn element(&self, a: Attribute) -> Result<Option<Self>, AxError> {
        self.attribute(a).map(|v| v.as_element().cloned())
    }
    pub fn windows(&self) -> Result<Option<Vec<Self>>, AxError> {
        self.attribute(Attribute::Windows).map(|v| match v {
            AttributeValue::Array(xs) => xs.iter().map(|x| x.as_element().cloned()).collect(),
            _ => None,
        })
    }
    pub fn attributes(&self, attrs: &[Attribute]) -> Result<Vec<Option<AttributeValue>>, AxError> {
        let names: Vec<_> = attrs.iter().map(|a| CFString::from_str(a.name())).collect();
        let arr = CFArray::from_retained_objects(&names);
        let (opts, mut raw) = (AXCopyMultipleAttributeOptions(0), ptr::null::<CFArray>());
        // SAFETY: live CFString array and valid out-pointer receiving +1 CFArray on success.
        let r = res(unsafe {
            self.0
                .copy_multiple_attribute_values(arr.as_opaque(), opts, NonNull::from(&mut raw))
        });
        match r {
            Ok(()) => {
                let Some(raw) = NonNull::new(raw.cast_mut()) else {
                    return Ok(vec![None; attrs.len()]);
                };
                // SAFETY: +1 CFArray of CFType items returned by Copy call.
                let items = unsafe { support::cf_array_items(&CFRetained::from_raw(raw)) };
                if items.len() != attrs.len() {
                    return Ok(vec![None; attrs.len()]);
                }
                items.iter().map(|i| decode_multi_item(i)).collect()
            }
            Err(e) if e.is_unsupported() => attrs
                .iter()
                .map(|&a| match self.attribute(a) {
                    Ok(v) => Ok(Some(v)),
                    Err(e) if e.is_invalid_element() => Err(e),
                    Err(_) => Ok(None),
                })
                .collect(),
            Err(e) => Err(e),
        }
    }
    pub fn is_settable(&self, attr: Attribute) -> Result<bool, AxError> {
        let (name, mut ok) = (CFString::from_str(attr.name()), 0u8);
        // SAFETY: live element, CFString, and local out-pointer.
        res(unsafe { self.0.is_attribute_settable(&name, NonNull::from(&mut ok)) })?;
        Ok(ok != 0)
    }
    /// Queries whether `attr` can be written on this element via `AXUIElementIsAttributeSettable`.
    pub fn is_attribute_settable(&self, attr: Attribute) -> Result<bool, AxError> {
        self.is_settable(attr)
    }
    fn set_cf(&self, attr: Attribute, val: &CFType) -> Result<(), AxError> {
        let name = CFString::from_str(attr.name());
        // SAFETY: live element, CFString, and CFType value.
        res(unsafe { self.0.set_attribute_value(&name, val) })
    }
    fn set_box<T>(&self, attr: Attribute, kind: u32, mut val: T) -> Result<(), AxError> {
        // SAFETY: `val` matches C struct for `kind` (1 = CGPoint, 2 = CGSize); `AXValueCreate` copies it.
        let v = unsafe { CfAxValue::new(AXValueType(kind), NonNull::from(&mut val).cast()) }
            .ok_or(AxError::IllegalArgument)?;
        self.set_cf(attr, &v)
    }
    pub fn set_position(&self, p: Point) -> Result<(), AxError> {
        self.set_box(Attribute::Position, 1, CGPoint::new(p.x, p.y))
    }
    pub fn set_size(&self, s: Size) -> Result<(), AxError> {
        self.set_box(Attribute::Size, 2, CGSize::new(s.width, s.height))
    }
    pub fn set_bool(&self, attr: Attribute, v: bool) -> Result<(), AxError> {
        self.set_cf(attr, CFBoolean::new(v))
    }
    /// Sets `AXFrontmost` on an application element.
    pub fn set_frontmost(&self, value: bool) -> Result<(), AxError> {
        self.set_bool(Attribute::Frontmost, value)
    }
    /// Sets `AXManualAccessibility` on an application element.
    pub fn set_manual_accessibility(&self, value: bool) -> Result<(), AxError> {
        self.set_bool(Attribute::ManualAccessibility, value)
    }
    /// Returns `true` if `AXMinimizeButton` exists and its `AXEnabled` attribute is `false`.
    #[must_use]
    pub fn is_minimize_disabled(&self) -> bool {
        let Ok(Some(button)) = self.element(Attribute::MinimizeButton) else {
            return false;
        };
        let _ok = button.set_messaging_timeout(MessagingTimeout::QUICK);
        button.bool(Attribute::Enabled).ok().flatten() == Some(false)
    }
    pub fn perform(&self, action: Action) -> Result<(), AxError> {
        let name = CFString::from_str(action.name());
        // SAFETY: live element and CFString action name.
        res(unsafe { self.0.perform_action(&name) })
    }
}
