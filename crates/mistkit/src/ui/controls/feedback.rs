use super::*;
/// Native macOS inline 3-state feedback for short or instant actions
/// (refresh, scan, sync, copy, clear cache, check updates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineFeedbackState {
    Idle,
    Loading,
    Confirmed { seq: u64, label: Option<String> },
}

pub struct InlineFeedbackSlotIvars {
    idle_view: Retained<NSView>,
    spinner: Retained<NSProgressIndicator>,
    confirmed_icon: Retained<NSImageView>,
    confirmed_pill: Option<Retained<MistCapsuleButton>>,
    spinner_running: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = InlineFeedbackSlotIvars]
    pub struct InlineFeedbackSlot;

    unsafe impl NSObjectProtocol for InlineFeedbackSlot {}

    impl InlineFeedbackSlot {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl InlineFeedbackSlot {
    /// Creates a self-contained zero-rebuild capsule slot (`Idle` button, centered `Small 16×16`
    /// native spinning `NSProgressIndicator`, green `checkmark.circle.fill` / `✓` pill).
    #[allow(clippy::too_many_arguments)]
    pub fn new_capsule(
        idle_title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        enabled: bool,
        initial_state: &InlineFeedbackState,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let local_bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let idle_btn = MistCapsuleButton::new(
            idle_title,
            local_bounds,
            tone,
            font_size,
            tag,
            target,
            action,
            mtm,
        );
        idle_btn.set_enabled(enabled);

        let confirmed_pill = MistCapsuleButton::new(
            "✓",
            local_bounds,
            CapsuleTone::ConfirmedGreen,
            font_size,
            tag,
            target,
            action,
            mtm,
        );
        confirmed_pill.set_enabled(false);
        confirmed_pill.setHidden(true);

        let spinner = make_native_spinner(local_bounds, NSControlSize::Small, false, mtm);
        let confirmed_icon = make_confirmed_check_icon(local_bounds, 19.0, mtm);
        confirmed_icon.setHidden(true);

        let idle_as_view: Retained<NSView> = idle_btn.into_super();
        let this = mtm.alloc::<Self>().set_ivars(InlineFeedbackSlotIvars {
            idle_view: idle_as_view.clone(),
            spinner: spinner.clone(),
            confirmed_icon: confirmed_icon.clone(),
            confirmed_pill: Some(confirmed_pill.clone()),
            spinner_running: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.addSubview(&idle_as_view);
        view.addSubview(&confirmed_pill);
        view.addSubview(&confirmed_icon);
        view.addSubview(&spinner);
        view.apply_state(initial_state);
        view
    }

    /// Creates a self-contained zero-rebuild compact status-dot slot (`8×8` dot, centered
    /// `Mini 12×12` native spinning `NSProgressIndicator`, centered green `checkmark.circle.fill`).
    pub fn new_status_dot(
        frame: CGRect,
        dot_tone: DotTone,
        initial_state: &InlineFeedbackState,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let local_bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let dot = MistCardView::new(
            CGRect::new(
                CGPoint::new(
                    (frame.size.width - 8.0) * 0.5,
                    (frame.size.height - 8.0) * 0.5,
                ),
                CGSize::new(8.0, 8.0),
            ),
            SurfaceStyle::StatusDot(dot_tone),
            false,
            mtm,
        );
        let spinner = make_native_spinner(local_bounds, NSControlSize::Mini, false, mtm);
        let confirmed_icon = make_confirmed_check_icon(local_bounds, 14.0, mtm);
        confirmed_icon.setHidden(true);

        let idle_as_view: Retained<NSView> = dot.into_super();
        let this = mtm.alloc::<Self>().set_ivars(InlineFeedbackSlotIvars {
            idle_view: idle_as_view.clone(),
            spinner: spinner.clone(),
            confirmed_icon: confirmed_icon.clone(),
            confirmed_pill: None,
            spinner_running: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.addSubview(&idle_as_view);
        view.addSubview(&confirmed_icon);
        view.addSubview(&spinner);
        view.apply_state(initial_state);
        view
    }

    /// Pure in-place `< 0.05ms` state switch via `setHidden` & native `NSProgressIndicator`
    /// animation control — never rebuilds the parent view, never drops focus, never resets
    /// sibling spinners.
    pub fn apply_state(&self, state: &InlineFeedbackState) {
        let iv = self.ivars();
        match state {
            InlineFeedbackState::Idle => {
                iv.idle_view.setHidden(false);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
                iv.confirmed_icon.setHidden(true);
                if let Some(ref pill) = iv.confirmed_pill {
                    pill.setHidden(true);
                }
            }
            InlineFeedbackState::Loading => {
                iv.idle_view.setHidden(true);
                iv.confirmed_icon.setHidden(true);
                if let Some(ref pill) = iv.confirmed_pill {
                    pill.setHidden(true);
                }
                if !iv.spinner_running.get() {
                    unsafe { iv.spinner.startAnimation(None) };
                    iv.spinner_running.set(true);
                }
            }
            InlineFeedbackState::Confirmed { label, .. } => {
                iv.idle_view.setHidden(true);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
                if let (Some(txt), Some(pill)) = (label.as_deref(), iv.confirmed_pill.as_ref()) {
                    pill.set_title(txt);
                    pill.setHidden(false);
                    iv.confirmed_icon.setHidden(true);
                } else {
                    if let Some(ref pill) = iv.confirmed_pill {
                        pill.setHidden(true);
                    }
                    iv.confirmed_icon.setHidden(false);
                }
            }
        }
    }
}
