# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# Preserve RideHostJni native entry points and JNI callback interfaces/methods
# invoked by string name from crates/ride-tauri/src/android_entry.rs.
-keep class com.ride.app.RideHostJni {
    public static native <methods>;
}
-keep interface com.ride.app.RideHostJni$RpcCallback {
    public void onResult(long, boolean, java.lang.String);
}
-keep interface com.ride.app.RideHostJni$EventListener {
    public void onEvent(java.lang.String);
}
-keep interface com.ride.app.RideHostJni$CentralLifecycleListener {
    public void onCentralLifecycle(java.lang.String);
}
-keepclassmembers class * implements com.ride.app.RideHostJni$RpcCallback {
    public void onResult(long, boolean, java.lang.String);
}
-keepclassmembers class * implements com.ride.app.RideHostJni$EventListener {
    public void onEvent(java.lang.String);
}
-keepclassmembers class * implements com.ride.app.RideHostJni$CentralLifecycleListener {
    public void onCentralLifecycle(java.lang.String);
}

# Preserve WebView @JavascriptInterface methods under R8 optimization.
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
