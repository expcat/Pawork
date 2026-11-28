#![allow(unexpected_cfgs)] // objc 0.2 macros use the historical cargo-clippy cfg.

use std::{
    cell::{Cell, RefCell},
    ffi::{c_void, CStr},
    marker::PhantomData,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
    time::Instant,
};

use block::ConcreteBlock;
use cocoa::{
    base::{id, nil},
    foundation::{NSPoint, NSRect, NSSize, NSString},
};
use objc::{
    class,
    declare::ClassDecl,
    msg_send,
    runtime::{Class, Object, Sel, BOOL, NO, YES},
    sel, sel_impl,
};
use raw_window_handle::{RawWindowHandle, WindowHandle};

use super::{dom, navigation_allowed, normalize_url, observe, BrowserState};

#[link(name = "WebKit", kind = "framework")]
extern "C" {}

const ERROR_IVAR: &str = "paworkBrowserError";
type ErrorState = RefCell<Option<String>>;
const GENERATION_IVAR: &str = "paworkBrowserGeneration";
type GenerationState = Cell<u64>;

static NEXT_OBSERVE_KEY: AtomicU64 = AtomicU64::new(1);

fn new_observe_key() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "__paworkObs_{:x}{:x}",
        nanos,
        NEXT_OBSERVE_KEY.fetch_add(1, Ordering::Relaxed)
    )
}

unsafe fn string(value: id) -> String {
    if value == nil {
        return String::new();
    }
    let ptr: *const std::ffi::c_char = msg_send![value, UTF8String];
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

unsafe fn address(request: id) -> String {
    let url: id = msg_send![request, URL];
    let absolute: id = msg_send![url, absoluteString];
    string(absolute)
}

unsafe fn set_error(this: &Object, value: Option<String>) {
    let ptr = *this.get_ivar::<*mut c_void>(ERROR_IVAR) as *const ErrorState;
    if let Some(state) = ptr.as_ref() {
        if let Ok(mut error) = state.try_borrow_mut() {
            *error = value;
        }
    }
}

unsafe fn bump_generation(this: &Object) {
    let ptr = *this.get_ivar::<*mut c_void>(GENERATION_IVAR) as *const GenerationState;
    if let Some(state) = ptr.as_ref() {
        state.set(state.get().wrapping_add(1));
    }
}

extern "C" fn decide_navigation(this: &Object, _: Sel, webview: id, action: id, handler: id) {
    unsafe {
        let request: id = msg_send![action, request];
        let allowed = navigation_allowed(&address(request));
        let target: id = msg_send![action, targetFrame];
        let download: BOOL = msg_send![action, shouldPerformDownload];
        let handler = &*(handler as *const block::Block<(isize,), ()>);
        if !allowed || download == YES {
            set_error(
                this,
                Some("不支持此导航或下载 / This navigation or download is not supported".into()),
            );
            handler.call((0,));
        } else if target == nil {
            // Keep new-window links inside the current task's page.
            let _: id = msg_send![request, retain];
            handler.call((0,));
            let _: id = msg_send![webview, loadRequest: request];
            let _: () = msg_send![request, release];
        } else {
            handler.call((1,));
        }
    }
}

extern "C" fn decide_response(this: &Object, _: Sel, _: id, response: id, handler: id) {
    unsafe {
        let can_show: BOOL = msg_send![response, canShowMIMEType];
        let url_response: id = msg_send![response, response];
        let allowed = navigation_allowed(&address(url_response));
        if can_show == NO || !allowed {
            set_error(
                this,
                Some("暂不支持下载 / Downloads are not supported yet".into()),
            );
        }
        (&*(handler as *const block::Block<(isize,), ()>)).call((if can_show == YES && allowed {
            1
        } else {
            0
        },));
    }
}

extern "C" fn started(this: &Object, _: Sel, _: id, _: id) {
    unsafe {
        set_error(this, None);
        bump_generation(this);
    }
}

extern "C" fn failed(this: &Object, _: Sel, _: id, _: id, error: id) {
    unsafe {
        let code: isize = msg_send![error, code];
        if code != -999 {
            let description: id = msg_send![error, localizedDescription];
            set_error(this, Some(string(description)));
        }
    }
}

extern "C" fn terminated(this: &Object, _: Sel, _: id) {
    unsafe {
        bump_generation(this);
        set_error(
            this,
            Some("网页进程已退出，请刷新 / Web content process exited; reload to retry".into()),
        );
    }
}

extern "C" fn create_webview(this: &Object, _: Sel, webview: id, _: id, action: id, _: id) -> id {
    unsafe {
        let request: id = msg_send![action, request];
        if navigation_allowed(&address(request)) {
            let _: id = msg_send![webview, loadRequest: request];
        } else {
            set_error(
                this,
                Some("不支持此链接 / This link is not supported".into()),
            );
        }
    }
    nil
}

fn delegate_class() -> &'static Class {
    static CLASS: OnceLock<&'static Class> = OnceLock::new();
    CLASS.get_or_init(|| unsafe {
        let mut decl = ClassDecl::new("PaworkBrowserDelegate", class!(NSObject))
            .expect("browser delegate class");
        decl.add_ivar::<*mut c_void>(ERROR_IVAR);
        decl.add_ivar::<*mut c_void>(GENERATION_IVAR);
        decl.add_method(
            sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
            decide_navigation as extern "C" fn(&Object, Sel, id, id, id),
        );
        decl.add_method(
            sel!(webView:decidePolicyForNavigationResponse:decisionHandler:),
            decide_response as extern "C" fn(&Object, Sel, id, id, id),
        );
        decl.add_method(
            sel!(webView:didStartProvisionalNavigation:),
            started as extern "C" fn(&Object, Sel, id, id),
        );
        decl.add_method(
            sel!(webView:didFailProvisionalNavigation:withError:),
            failed as extern "C" fn(&Object, Sel, id, id, id),
        );
        decl.add_method(
            sel!(webView:didFailNavigation:withError:),
            failed as extern "C" fn(&Object, Sel, id, id, id),
        );
        decl.add_method(
            sel!(webViewWebContentProcessDidTerminate:),
            terminated as extern "C" fn(&Object, Sel, id),
        );
        decl.add_method(
            sel!(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:),
            create_webview as extern "C" fn(&Object, Sel, id, id, id, id) -> id,
        );
        decl.register()
    })
}

/// Main-thread-only owner of a system WebKit view. The borrowed parent is retained.
pub struct BrowserView {
    view: id,
    parent: id,
    delegate: id,
    error: Box<ErrorState>,
    // Rc 共享：snapshot / read 的 completion 回调在回调时核对代际，
    // 导航发生在派发与回调之间时明确拒绝（不把新页标成旧页）。
    generation: Rc<GenerationState>,
    // 固定 DOM 脚本全部在隔离 content world 求值：观测状态（revision
    // 计数器）不在页面主世界暴露，网页无法枚举或改写它伪造新鲜度。
    world: id,
    handles: Rc<RefCell<observe::HandleTable>>,
    observe_key: String,
    _main_thread: PhantomData<Rc<()>>,
}

impl BrowserView {
    pub fn new(parent: WindowHandle<'_>) -> Result<Self, String> {
        let RawWindowHandle::AppKit(handle) = parent.as_raw() else {
            return Err("浏览器需要 AppKit 窗口 / Browser requires an AppKit window".into());
        };
        unsafe {
            let main: BOOL = msg_send![class!(NSThread), isMainThread];
            if main != YES {
                return Err("Browser must be created on the AppKit main thread".into());
            }
            let parent = handle.ns_view.as_ptr() as id;
            let config: id = msg_send![class!(WKWebViewConfiguration), new];
            let store: id = msg_send![class!(WKWebsiteDataStore), nonPersistentDataStore];
            let _: () = msg_send![config, setWebsiteDataStore: store];
            let preferences: id = msg_send![config, preferences];
            let _: () = msg_send![preferences, setJavaScriptCanOpenWindowsAutomatically: NO];
            let _: () = msg_send![preferences, setTabFocusesLinks: YES];
            let view: id = msg_send![class!(WKWebView), alloc];
            // 隐藏观测也需要真实布局视口：首版默认 1024×768，面板可见时
            // canvas 会按实测 bounds 覆盖。
            let view: id = msg_send![view, initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1024.0, 768.0)) configuration: config];
            let _: () = msg_send![config, release];
            if view == nil {
                return Err("Unable to create the system WebKit view".into());
            }
            let world_name = NSString::alloc(nil).init_str("pawork-observe");
            let world: id = msg_send![class!(WKContentWorld), worldWithName: world_name];
            let _: () = msg_send![world_name, release];
            if world == nil {
                let _: () = msg_send![view, release];
                return Err("Unable to create the isolated content world".into());
            }
            let _: id = msg_send![world, retain];
            let error = Box::new(RefCell::new(None));
            let generation: Rc<GenerationState> = Rc::new(Cell::new(0));
            let delegate: id = msg_send![delegate_class(), new];
            (*delegate).set_ivar(ERROR_IVAR, (&*error as *const ErrorState) as *mut c_void);
            (*delegate).set_ivar(GENERATION_IVAR, Rc::as_ptr(&generation) as *mut c_void);
            let _: () = msg_send![view, setNavigationDelegate: delegate];
            let _: () = msg_send![view, setUIDelegate: delegate];
            let _: () = msg_send![view, setHidden: YES];
            let _: id = msg_send![parent, retain];
            let _: () = msg_send![parent, addSubview: view];
            Ok(Self {
                view,
                parent,
                delegate,
                error,
                generation,
                world,
                handles: Rc::new(RefCell::new(observe::HandleTable::default())),
                observe_key: new_observe_key(),
                _main_thread: PhantomData,
            })
        }
    }

    pub fn navigate(&self, input: &str) -> Result<(), String> {
        let url = normalize_url(input)?;
        unsafe {
            let text = NSString::alloc(nil).init_str(&url);
            let address: id = msg_send![class!(NSURL), URLWithString: text];
            let _: () = msg_send![text, release];
            if address == nil {
                return Err("Invalid website address".into());
            }
            *self.error.borrow_mut() = None;
            let request: id = msg_send![class!(NSURLRequest), requestWithURL: address];
            let _: id = msg_send![self.view, loadRequest: request];
        }
        Ok(())
    }

    pub fn state(&self) -> BrowserState {
        unsafe {
            let url: id = msg_send![self.view, URL];
            // 首次导航开始前 URL 为 nil：向 nil 发消息会触发 debug 断言
            //（探针实测），空地址按空串处理。
            let address: id = if url == nil {
                nil
            } else {
                msg_send![url, absoluteString]
            };
            let title: id = msg_send![self.view, title];
            let loading: BOOL = msg_send![self.view, isLoading];
            let back: BOOL = msg_send![self.view, canGoBack];
            let forward: BOOL = msg_send![self.view, canGoForward];
            BrowserState {
                url: string(address),
                title: string(title),
                loading: loading == YES,
                can_go_back: back == YES,
                can_go_forward: forward == YES,
                error: self.error.borrow().clone(),
            }
        }
    }

    /// CU-14：当前页面代际（provisional 导航 / 内容进程终止 +1），
    /// 供宿主标签列表回报各标签的代际归属。
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub fn back(&self) {
        unsafe {
            let _: id = msg_send![self.view, goBack];
        }
    }
    pub fn forward(&self) {
        unsafe {
            let _: id = msg_send![self.view, goForward];
        }
    }
    pub fn reload(&self) {
        unsafe {
            *self.error.borrow_mut() = None;
            let _: id = msg_send![self.view, reload];
        }
    }
    pub fn stop(&self) {
        unsafe {
            let _: () = msg_send![self.view, stopLoading];
        }
    }

    pub fn set_bounds(&self, x: f64, y: f64, width: f64, height: f64) {
        if ![x, y, width, height].into_iter().all(f64::is_finite) {
            return;
        }
        unsafe {
            let bounds: NSRect = msg_send![self.parent, bounds];
            let flipped: BOOL = msg_send![self.parent, isFlipped];
            let y = if flipped == YES {
                y
            } else {
                bounds.size.height - y - height
            };
            let _: () = msg_send![self.view, setFrame: NSRect::new(NSPoint::new(x, y), NSSize::new(width.max(0.0), height.max(0.0)))];
        }
    }

    pub fn is_focused(&self) -> bool {
        unsafe {
            let window: id = msg_send![self.parent, window];
            let responder: id = msg_send![window, firstResponder];
            if responder == nil {
                return false;
            }
            let is_view: BOOL = msg_send![responder, isKindOfClass: class!(NSView)];
            is_view == YES && {
                let descendant: BOOL = msg_send![responder, isDescendantOf: self.view];
                descendant == YES
            }
        }
    }

    pub fn set_visible(&self, visible: bool) {
        unsafe {
            let hidden: BOOL = msg_send![self.view, isHidden];
            if (hidden == NO) == visible {
                return;
            }
            if !visible && self.is_focused() {
                self.focus_parent();
            }
            let _: () = msg_send![self.view, setHidden: if visible { NO } else { YES }];
        }
    }

    /// Return keyboard input to the host UI without hiding or recreating the page.
    pub fn focus_parent(&self) {
        unsafe {
            let window: id = msg_send![self.parent, window];
            let _: BOOL = msg_send![window, makeFirstResponder: self.parent];
        }
    }

    pub fn read_page(&self, callback: impl FnOnce(Result<String, String>) + 'static) {
        let state = self.state();
        let handles = self.handles.clone();
        let generation = self.generation.get();
        let generation_cell = Rc::clone(&self.generation);
        let viewport = self.viewport();
        self.evaluate(
            dom::read_page_script(&self.observe_key),
            move |raw| {
                // CU-13 复审：派发与回调之间发生导航时，脚本读到的是
                // 新页而句柄/元数据按旧代签发——明确拒绝，让调用方重读。
                if generation_cell.get() != generation {
                    return Err(
                        "页面在读取期间导航，请重读 / Page navigated during read — read again"
                            .into(),
                    );
                }
                let data = dom::decode_envelope(&raw)?;
                let mut handles = handles.borrow_mut();
                observe::finalize_observation(
                    data,
                    &state.url,
                    &state.title,
                    generation,
                    viewport,
                    &mut handles,
                    Instant::now(),
                )
            },
            callback,
        );
    }

    pub fn click(&self, selector: &str, callback: impl FnOnce(Result<String, String>) + 'static) {
        if let Err(error) = dom::require_selector(selector) {
            callback(Err(error));
            return;
        }
        self.evaluate(
            dom::click_script(selector),
            |raw| dom::encode_success(dom::decode_envelope(&raw)?),
            callback,
        );
    }

    pub fn type_text(
        &self,
        selector: &str,
        text: &str,
        callback: impl FnOnce(Result<String, String>) + 'static,
    ) {
        if let Err(error) = dom::require_selector(selector) {
            callback(Err(error));
            return;
        }
        self.evaluate(
            dom::type_text_script(selector, text),
            |raw| dom::encode_success(dom::decode_envelope(&raw)?),
            callback,
        );
    }

    fn viewport(&self) -> (f64, f64) {
        unsafe {
            let frame: NSRect = msg_send![self.view, frame];
            (frame.size.width, frame.size.height)
        }
    }

    /// Click an element by a handle issued by the latest read. The handle is
    /// consumed exactly once when all freshness checks pass; dispatch failures
    /// never return it for reuse.
    pub fn click_handle(
        &self,
        handle: &str,
        callback: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let entry = match self.handles.borrow_mut().take_valid(
            handle,
            self.generation.get(),
            Instant::now(),
        ) {
            Ok(entry) => entry,
            Err(error) => {
                callback(Err(error));
                return;
            }
        };
        self.evaluate(
            dom::click_handle_script(
                &self.observe_key,
                &entry.selector,
                &entry.url,
                entry.revision,
            ),
            |raw| dom::encode_success(dom::decode_envelope(&raw)?),
            callback,
        );
    }

    /// Type into an element by a handle issued by the latest read; same
    /// one-shot and freshness semantics as `click_handle`.
    pub fn type_handle(
        &self,
        handle: &str,
        text: &str,
        callback: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let entry = match self.handles.borrow_mut().take_valid(
            handle,
            self.generation.get(),
            Instant::now(),
        ) {
            Ok(entry) => entry,
            Err(error) => {
                callback(Err(error));
                return;
            }
        };
        self.evaluate(
            dom::type_handle_script(
                &self.observe_key,
                &entry.selector,
                text,
                &entry.url,
                entry.revision,
            ),
            |raw| dom::encode_success(dom::decode_envelope(&raw)?),
            callback,
        );
    }

    /// Capture the current page as a bounded JPEG without activating or
    /// focusing anything: `takeSnapshot` renders in the web content process
    /// and also works while the view is hidden. The result JSON carries
    /// `jpeg_base64` plus image/viewport sizes and the page generation.
    pub fn snapshot(&self, callback: impl FnOnce(Result<String, String>) + 'static) {
        let state = self.state();
        let generation = self.generation.get();
        let generation_cell = Rc::clone(&self.generation);
        let viewport = self.viewport();
        if viewport.0 <= 0.0 || viewport.1 <= 0.0 {
            callback(Err(
                "浏览器尚无可见尺寸 / Browser view has no size yet".into()
            ));
            return;
        }
        let done = RefCell::new(Some(callback));
        unsafe {
            let config: id = msg_send![class!(WKSnapshotConfiguration), new];
            let _: () = msg_send![config, setRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(viewport.0, viewport.1))];
            let block = ConcreteBlock::new(move |image: id, error: id| {
                let raw = if error != nil {
                    let description: id = msg_send![error, localizedDescription];
                    Err(string(description))
                } else if image == nil {
                    Err("截图未返回图像 / Snapshot returned no image".into())
                } else if generation_cell.get() != generation {
                    // CU-13 复审：截图渲染期间页面导航／内容进程终止会
                    // 推进代际；像素已不属于标签声称的页面，明确拒绝。
                    Err(
                        "页面在截图期间导航，请重试 / Page navigated during snapshot — try again"
                            .into(),
                    )
                } else {
                    encode_snapshot_jpeg(image).map(|(jpeg, width, height)| {
                        serde_json::json!({
                            "url": state.url,
                            "title": state.title,
                            "generation": generation,
                            "viewport": {"width": viewport.0, "height": viewport.1},
                            "image": {"width": width, "height": height},
                            "jpeg_base64": base64::Engine::encode(
                                &base64::engine::general_purpose::STANDARD,
                                &jpeg,
                            ),
                        })
                        .to_string()
                    })
                };
                if let Some(callback) = done.borrow_mut().take() {
                    callback(raw);
                }
            });
            let block = block.copy();
            let _: () = msg_send![self.view, takeSnapshotWithConfiguration: config completionHandler: &*block];
            let _: () = msg_send![config, release];
        }
    }

    fn evaluate(
        &self,
        script: String,
        map: impl FnOnce(String) -> Result<String, String> + 'static,
        callback: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let done = RefCell::new(Some((map, callback)));
        unsafe {
            let text = NSString::alloc(nil).init_str(&script);
            let block = ConcreteBlock::new(move |result: id, error: id| {
                let raw = {
                    if error != nil {
                        let description: id = msg_send![error, localizedDescription];
                        Err(string(description))
                    } else {
                        Ok(string(result))
                    }
                };
                if let Some((map, callback)) = done.borrow_mut().take() {
                    callback(raw.and_then(map));
                }
            });
            let block = block.copy();
            // 隔离 content world：脚本共享 DOM 但不共享页面主世界的 JS
            // 全局，观测状态（window[KEY]）对网页不可见、不可改写。
            // SDK 只声明 inFrame: 形态（frame=nil 即主框架）；漏掉
            // inFrame: 的 selector 不存在，运行期才暴露。
            let _: () = msg_send![self.view, evaluateJavaScript: text inFrame: nil inContentWorld: self.world completionHandler: &*block];
            let _: () = msg_send![text, release];
        }
    }
}

impl Drop for BrowserView {
    fn drop(&mut self) {
        self.set_visible(false);
        unsafe {
            let _: () = msg_send![self.view, setNavigationDelegate: nil];
            let _: () = msg_send![self.view, setUIDelegate: nil];
            self.stop();
            let _: () = msg_send![self.view, removeFromSuperview];
            let _: () = msg_send![self.view, release];
            (*self.delegate).set_ivar(ERROR_IVAR, std::ptr::null_mut::<c_void>());
            (*self.delegate).set_ivar(GENERATION_IVAR, std::ptr::null_mut::<c_void>());
            let _: () = msg_send![self.delegate, release];
            let _: () = msg_send![self.world, release];
            let _: () = msg_send![self.parent, release];
        }
    }
}

const MAX_SNAPSHOT_EDGE: f64 = 1280.0;
const MAX_SNAPSHOT_BYTES: usize = 512 * 1024;

/// Re-encode an `NSImage` snapshot as a JPEG within the CU-04 budget: longest
/// edge ≤1280 px and ≤512 KiB via a 75/50/30 quality ladder.
unsafe fn encode_snapshot_jpeg(image: id) -> Result<(Vec<u8>, usize, usize), String> {
    let tiff: id = msg_send![image, TIFFRepresentation];
    if tiff == nil {
        return Err("截图不含像素 / Snapshot has no pixels".into());
    }
    let source: id = msg_send![class!(NSBitmapImageRep), alloc];
    let source: id = msg_send![source, initWithData: tiff];
    if source == nil {
        return Err("截图不含像素 / Snapshot has no pixels".into());
    }
    let result = encode_snapshot_rep(source);
    let _: () = msg_send![source, release];
    result
}

unsafe fn encode_snapshot_rep(source: id) -> Result<(Vec<u8>, usize, usize), String> {
    let pw: i64 = msg_send![source, pixelsWide];
    let ph: i64 = msg_send![source, pixelsHigh];
    if pw <= 0 || ph <= 0 {
        return Err("截图不含像素 / Snapshot has no pixels".into());
    }
    let longest = pw.max(ph) as f64;
    let scale = if longest > MAX_SNAPSHOT_EDGE {
        MAX_SNAPSHOT_EDGE / longest
    } else {
        1.0
    };
    let tw = ((pw as f64) * scale).floor().max(1.0) as i64;
    let th = ((ph as f64) * scale).floor().max(1.0) as i64;
    let target: id = msg_send![class!(NSBitmapImageRep), alloc];
    let color = NSString::alloc(nil).init_str("NSDeviceRGBColorSpace");
    let target: id = msg_send![target, initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>()
        pixelsWide: tw
        pixelsHigh: th
        bitsPerSample: 8i64
        samplesPerPixel: 4i64
        hasAlpha: YES
        isPlanar: NO
        colorSpaceName: color
        bitmapFormat: 0u64
        bytesPerRow: tw * 4
        bitsPerPixel: 32i64];
    let _: () = msg_send![color, release];
    if target == nil {
        return Err("无法创建位图 / Unable to allocate bitmap".into());
    }
    let context: id =
        msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: target];
    if context == nil {
        let _: () = msg_send![target, release];
        return Err("无法创建绘图上下文 / Unable to allocate graphics context".into());
    }
    let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
    let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: context];
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(tw as f64, th as f64));
    let white: id = msg_send![class!(NSColor), whiteColor];
    let _: () = msg_send![white, set];
    let _: () = msg_send![class!(NSBezierPath), fillRect: rect];
    let _: BOOL = msg_send![source, drawInRect: rect];
    let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
    for quality in [0.75f64, 0.5, 0.3] {
        let key = NSString::alloc(nil).init_str("NSImageCompressionFactor");
        let number: id = msg_send![class!(NSNumber), numberWithDouble: quality];
        let props: id = msg_send![class!(NSDictionary), dictionaryWithObject: number forKey: key];
        let _: () = msg_send![key, release];
        // NSBitmapImageFileTypeJPEG = 3
        let data: id = msg_send![target, representationUsingType: 3u64 properties: props];
        if data == nil {
            continue;
        }
        let len: usize = msg_send![data, length];
        let ptr: *const u8 = msg_send![data, bytes];
        if ptr.is_null() || len == 0 {
            continue;
        }
        let bytes = std::slice::from_raw_parts(ptr, len).to_vec();
        if len <= MAX_SNAPSHOT_BYTES {
            let _: () = msg_send![target, release];
            return Ok((bytes, tw as usize, th as usize));
        }
    }
    let _: () = msg_send![target, release];
    Err("截图超过 512KiB / Snapshot exceeds 512KiB".into())
}
