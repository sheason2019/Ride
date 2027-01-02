import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

fun computeSemverVersionCode(versionName: String, fallback: Int): Int {
    val match = Regex("""^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$""")
        .matchEntire(versionName.trim().removePrefix("v"))
        ?: return fallback
    val major = match.groupValues[1].toIntOrNull() ?: return fallback
    val minor = match.groupValues[2].toIntOrNull() ?: return fallback
    val patch = match.groupValues[3].toIntOrNull() ?: return fallback
    if (major > 200 || minor > 99 || patch > 99) return fallback
    val pre = match.groupValues[4]
    val preOffset = if (pre.isEmpty()) {
        999
    } else {
        val parts = pre.split('.')
        val label = parts.firstOrNull()?.lowercase().orEmpty()
        val num = parts.getOrNull(1)?.toIntOrNull()?.coerceAtLeast(0) ?: 0
        when (label) {
            "pr" -> {
                val buildNum = parts.getOrNull(2)?.toIntOrNull()?.coerceAtLeast(0) ?: num
                50 + buildNum.coerceAtMost(49)
            }
            "dev" -> 100 + num.coerceAtMost(99)
            "alpha" -> 200 + num.coerceAtMost(199)
            "beta" -> 400 + num.coerceAtMost(199)
            "rc" -> 600 + num.coerceAtMost(398)
            else -> 50 + num.coerceAtMost(49)
        }
    }
    return (major * 10_000 + minor * 100 + patch) * 1_000 + preOffset
}

val buildFlavor = System.getenv("RIDE_BUILD_FLAVOR")?.trim()?.lowercase()
    ?.takeIf { it.isNotEmpty() } ?: "debug"
val resolvedApplicationId = when (buildFlavor) {
    "prod" -> "com.ride.app"
    "dev" -> "com.ride.app.dev"
    "debug" -> "com.ride.app.debug"
    else -> error("Unsupported RIDE_BUILD_FLAVOR `$buildFlavor` (expected prod, dev, or debug)")
}
val resolvedAppName = when (buildFlavor) {
    "prod" -> "Ride"
    "dev" -> "Ride Dev"
    else -> "Ride Debug"
}
val resolvedVersionName = System.getenv("RIDE_APP_VERSION")?.trim()?.takeIf { it.isNotEmpty() }
    ?: tauriProperties.getProperty("tauri.android.versionName", "1.0")
val fallbackVersionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
val explicitVersionCode = System.getenv("RIDE_ANDROID_VERSION_CODE")?.trim()?.toIntOrNull()
    ?.takeIf { it > 0 }

android {
    compileSdk = System.getenv("ANDROID_COMPILE_SDK")?.toIntOrNull() ?: 36
    namespace = "com.ride.app"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "true"
        applicationId = resolvedApplicationId
        resValue("string", "app_name", resolvedAppName)
        resValue("string", "main_activity_title", resolvedAppName)
        minSdk = 24
        targetSdk = System.getenv("ANDROID_TARGET_SDK")?.toIntOrNull() ?: 35
        versionCode = explicitVersionCode ?: computeSemverVersionCode(resolvedVersionName, fallbackVersionCode)
        versionName = resolvedVersionName
    }
    buildTypes {
        getByName("debug") {
            versionNameSuffix = "-debug"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            if (buildFlavor == "debug") {
                signingConfig = signingConfigs.getByName("debug")
            }
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    packaging {
        jniLibs.useLegacyPackaging = false
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
        resValues = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
