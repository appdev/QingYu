# JNI entry points called from Rust (src/android.rs, src/spelling/android.rs, vendor/gpui_android).
-keep class com.s1dashu.quietmd.QuietNative { *; }
-keep class org.holool.gpui.GpuiNative { *; }
-keep class com.s1dashu.quietmd.QuietActivity { public *; }
-keep class org.holool.gpui.GpuiActivity { public *; protected *; }

# QR scan activity and XML-inflated custom views.
-keep class com.s1dashu.quietmd.QingYuScanActivity { *; }
-keep class com.s1dashu.quietmd.QingYuBarcodeView { public <init>(android.content.Context, android.util.AttributeSet); }
-keep class com.s1dashu.quietmd.QingYuViewfinderView { public <init>(android.content.Context, android.util.AttributeSet); }
-keep class com.journeyapps.barcodescanner.DecoratedBarcodeView { public <init>(android.content.Context, android.util.AttributeSet); }
-keep enum com.google.zxing.BarcodeFormat { *; }
-keep enum com.google.zxing.DecodeHintType { *; }
