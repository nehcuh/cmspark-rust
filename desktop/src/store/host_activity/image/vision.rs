//! Vision consumes the validated in-memory PNG. No file, screen, app, model
//! connection or clipboard participates in this request.
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSString};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

pub(super) fn recognize(bytes: &[u8], language: &str) -> Option<String> {
    // SAFETY: VNImageRequestHandler and VNRecognizeTextRequest are retained
    // on one worker. The synchronous API takes NSArray<VNRequest *> and an
    // NSError out parameter; results are VNRecognizedTextObservation objects.
    autoreleasepool(|_| unsafe {
        let data = NSData::with_bytes(bytes);
        let options = NSDictionary::<NSString, AnyObject>::new();
        let handler: Allocated<AnyObject> = msg_send![class!(VNImageRequestHandler), alloc];
        let handler: Option<Retained<AnyObject>> =
            msg_send![handler,initWithData:&*data,options:&*options];
        let handler = handler?;
        let request: Retained<AnyObject> = msg_send![class!(VNRecognizeTextRequest), new];
        let language = NSString::from_str(language);
        let languages = NSArray::from_slice(&[&*language]);
        let _: () = msg_send![&*request,setRecognitionLanguages:&*languages];
        let requests = NSArray::from_slice(&[&*request]);
        let result: std::result::Result<(), Retained<NSError>> =
            msg_send![&*handler,performRequests:&*requests,error:_];
        result.ok()?;
        let observations: Option<Retained<NSArray<AnyObject>>> = msg_send![&*request, results];
        let observations = observations?;
        let mut text = String::new();
        for index in 0..observations.count() {
            let observation = observations.objectAtIndex(index);
            let top: Retained<NSArray<AnyObject>> = msg_send![&*observation,topCandidates:1usize];
            if let Some(item) = top.firstObject() {
                let line: Retained<NSString> = msg_send![&*item, string];
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&line.to_string());
                if text.len() > 96000 {
                    return None;
                }
            }
        }
        Some(text)
    })
}
