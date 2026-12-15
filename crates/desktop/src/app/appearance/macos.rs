//! GPUI와 네이티브 웹뷰를 함께 덮는 직전 프레임에 원형 구멍을 넓혀 새 테마를 드러낸다.
//! 다른 창이나 화면 전체를 읽지 않는다. 이 창의 전환용 이미지는 메모리에만 머문다.
use super::AppView;
use gpui_kit::{Context, Pixels, Point, Task, Window};
use objc2_app_kit::{NSView, NSWorkspace};
use objc2_core_foundation::{CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGMutablePath, CGRectNull, CGWindowImageOption, CGWindowListOption};
use objc2_foundation::ns_string;
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CAShapeLayer, CATransaction, kCAFillRuleEvenOdd};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{ptr, time::Duration};

const DURATION: Duration = Duration::from_millis(1000);

fn radius(size: CGSize, center: CGPoint) -> f64 {
    center.x.max(size.width - center.x).hypot(center.y.max(size.height - center.y)).ceil() + 1.
}

fn mask_path(bounds: CGRect, center: CGPoint, radius: f64) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    let hole = CGRect::new(CGPoint::new(center.x - radius, center.y - radius), CGSize::new(2. * radius, 2. * radius));
    // 두 경로의 점 개수와 순서를 맞추면 Core Animation이 원의 크기만 보간한다.
    unsafe {
        CGMutablePath::add_rect(Some(&path), ptr::null(), bounds);
        CGMutablePath::add_ellipse_in_rect(Some(&path), ptr::null(), hole);
    }
    path
}

pub(super) fn reveal(window: &Window, origin: Point<Pixels>, cx: &mut Context<AppView>) -> Option<Task<()>> {
    if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return None;
    }
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(raw) = handle.as_raw() else { return None };
    // GPUI 창에서 빌린 NSView는 이 클릭 처리 동안만, UI 스레드에서 사용한다.
    let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
    let native = view.window()?;
    let host = view.layer()?;
    let bounds = host.bounds();
    let id = u32::try_from(native.windowNumber()).ok().filter(|&id| id != 0)?;
    // 창 하나만 지정한다. 이전 이미지를 얻을 수 없는 환경에서도 테마는 즉시 바뀐다.
    #[allow(deprecated)]
    let image = objc2_core_graphics::CGWindowListCreateImage(
        unsafe { CGRectNull },
        CGWindowListOption::OptionIncludingWindow,
        id,
        CGWindowImageOption::BoundsIgnoreFraming,
    )?;
    let x = f64::from(f32::from(origin.x));
    let y = f64::from(f32::from(origin.y));
    let center = CGPoint::new(x, if host.isGeometryFlipped() { y } else { bounds.size.height - y });
    let start = mask_path(bounds, center, 0.01);
    let end = mask_path(bounds, center, radius(bounds.size, center));
    let overlay = CALayer::layer();
    let mask = CAShapeLayer::layer();
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("path")));
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    overlay.setFrame(bounds);
    overlay.setZPosition(1000.);
    mask.setFrame(bounds);
    mask.setPath(Some(&end));
    // CALayer.contents는 CGImage를, path 애니메이션은 CGPath를 보유한다.
    unsafe {
        overlay.setContents(Some(CFType::as_ref(&image)));
        mask.setFillRule(kCAFillRuleEvenOdd);
        overlay.setMask(Some(&mask));
        animation.setFromValue(Some(CFType::as_ref(&start)));
        animation.setToValue(Some(CFType::as_ref(&end)));
    }
    animation.setDuration(DURATION.as_secs_f64());
    animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(0.4, 0., 0.6, 1.)));
    mask.addAnimation_forKey(&animation, Some(ns_string!("theme-reveal")));
    host.addSublayer(&overlay);
    CATransaction::commit();

    // 다시 누르거나 창을 닫아 task가 취소되는 때도 레이어를 떼어 낸다.
    let cleanup = scopeguard::guard(overlay, |layer| layer.removeFromSuperlayer());
    Some(cx.spawn(async move |_, cx| {
        cx.background_executor().timer(DURATION + Duration::from_millis(50)).await;
        drop(cleanup);
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_covers_all_corners_including_after_resize() {
        for size in [CGSize::new(1440., 900.), CGSize::new(1100., 700.), CGSize::new(850., 1200.)] {
            for center in [CGPoint::new(size.width - 24., 16.), CGPoint::new(0., 0.), CGPoint::new(400., 620.)] {
                let r = radius(size, center);
                for x in [0., size.width] {
                    for y in [0., size.height] {
                        assert!(r > (x - center.x).hypot(y - center.y));
                    }
                }
            }
        }
    }
}
