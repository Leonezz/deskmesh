plugins {
    id("com.android.application") version "8.11.2"
    id("org.jetbrains.kotlin.android") version "2.2.21"
}

val nativeLibs = layout.buildDirectory.dir("generated/jniLibs")
val appIcon by tasks.registering(Copy::class) {
    from("../../packaging/assets/deskmesh-256.png")
    into(layout.buildDirectory.dir("generated/brand/drawable-nodpi"))
    rename { "deskmesh.png" }
}
android {
    namespace = "cc.zhuwenq.deskmesh"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "cc.zhuwenq.deskmesh"
        minSdk = 33
        targetSdk = 36
        versionCode = 6
        versionName = "0.3.4"
        ndk.abiFilters += "arm64-v8a"
    }
    signingConfigs {
        val keystorePath = System.getenv("ANDROID_KEYSTORE_PATH")
        val keystorePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
        val keyAlias = System.getenv("ANDROID_KEY_ALIAS")
        val keyPassword = System.getenv("ANDROID_KEY_PASSWORD") ?: keystorePassword
        if (!keystorePath.isNullOrBlank() && !keystorePassword.isNullOrBlank() && !keyAlias.isNullOrBlank()) {
            create("release") {
                storeFile = file(keystorePath)
                storePassword = keystorePassword
                this.keyAlias = keyAlias
                this.keyPassword = keyPassword
                storeType = "PKCS12"
            }
        }
    }
    buildTypes {
        getByName("release") {
            signingConfigs.findByName("release")?.let { signingConfig = it }
        }
    }
    sourceSets["main"].jniLibs.srcDir(nativeLibs)
    sourceSets["main"].res.srcDir(layout.buildDirectory.dir("generated/brand"))
    buildFeatures { aidl = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin { jvmToolchain(17) }

dependencies {
    implementation("androidx.annotation:annotation:1.9.1")
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")
    testImplementation("junit:junit:4.13.2")
}

// Let Cargo handle dependency tracking, including changes to workspace crates.
val ndkDir = androidComponents.sdkComponents.ndkDirectory
val buildNative by tasks.registering(Exec::class) {
    val os = System.getProperty("os.name")
    val host = when {
        os.startsWith("Mac") -> "darwin-x86_64"
        os.startsWith("Windows") -> "windows-x86_64"
        else -> "linux-x86_64"
    }
    val target = "aarch64-linux-android"
    val cargoOutput = layout.buildDirectory.dir("cargo").get().asFile
    val lib = "$target/release/libdeskmesh_android.so"
    val destination = nativeLibs.get().dir("arm64-v8a").asFile
    workingDir(rootDir.resolve("../.."))
    commandLine("cargo", "build", "--locked", "--release", "-p", "deskmesh-android", "--target", target)
    environment("CARGO_TARGET_DIR", cargoOutput)
    doFirst {
        val bin = ndkDir.get().asFile.resolve("toolchains/llvm/prebuilt/$host/bin")
        val clang = bin.resolve("aarch64-linux-android33-clang" + if (host.startsWith("windows")) ".cmd" else "")
        environment("CC_aarch64_linux_android", clang)
        environment("AR_aarch64_linux_android", bin.resolve("llvm-ar"))
        environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", clang)
        environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS", "-C link-arg=-Wl,-z,max-page-size=16384")
    }
    doLast {
        destination.mkdirs()
        cargoOutput.resolve(lib).copyTo(destination.resolve("libdeskmesh_android.so"), overwrite = true)
    }
}
tasks.named("preBuild") { dependsOn(buildNative, appIcon) }
