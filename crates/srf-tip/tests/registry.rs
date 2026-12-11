//! 注册表路径与 GUID 格式化。
//!
//! 这两个字符串写错，系统就找不到 TIP：`DllGetClassObject` 永远不被调用，
//! 输入法在语言栏里选得到、按下去却没反应，而且不报任何错。
//! 所以它们单独测，比装到系统里发现打不了字便宜得多。

use srf_tip::{clsid_key, clsid_string};

#[test]
fn clsid_字符串是标准格式() {
    assert_eq!(clsid_string(), "2F7C2A10-5B6D-4E8F-9A21-7C3D5E6F8A90");
}

#[test]
fn 注册表键带大括号() {
    // 少了 `{` `}` 这一对，系统按 CLSID 查找就落空
    assert_eq!(
        clsid_key(),
        r"Software\Classes\CLSID\{2F7C2A10-5B6D-4E8F-9A21-7C3D5E6F8A90}"
    );
    assert!(clsid_key().ends_with('}'));
    assert!(clsid_key().contains('{'));
}
