import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
}

/** The app has the kernel's version: the one of the workspace in the repository's Cargo.toml. */
val kernelVersion: String = providers.fileContents(rootProject.layout.projectDirectory.file("../../Cargo.toml")).asText
    .map { Regex("""^version = "(.+)"""", RegexOption.MULTILINE).find(it)!!.groupValues[1] }.get()

/** Whether the kernel has a source of updates of the app: only then does the app ask to install them. */
val updates: Boolean = providers.fileContents(rootProject.layout.projectDirectory.file("../../crates/engine/src/app_update/source.json")).asText
    .map { Regex(""""url"\s*:\s*"[^"]""").containsMatchIn(it) }.get()

val kernelOutput: Directory = rootProject.layout.projectDirectory.dir("../../target/android")

android {
    namespace = "dev.rivulet.app"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }

    defaultConfig {
        applicationId = "dev.rivulet.app"
        minSdk = 31
        targetSdk = 37
        // The system refuses an update that does not raise it: 0.6.0 is 600, 1.2.3 is 10203.
        versionCode = kernelVersion.substringBefore('-').split('.').map(String::toInt).let { (major, minor, patch) ->
            require(minor < 100 && patch < 100) { "no version code for $kernelVersion" }
            major * 10_000 + minor * 100 + patch
        }
        versionName = kernelVersion
    }

    // The release key stays outside the repository: a properties file named by the Gradle
    // property `rivulet.signing` or the environment variable RIVULET_SIGNING holds
    // storeFile, storePassword, keyAlias and keyPassword. Without it, release builds are
    // signed with the debug key.
    val signing = providers.gradleProperty("rivulet.signing").orElse(providers.environmentVariable("RIVULET_SIGNING")).orNull
    if (signing != null) {
        val props = Properties().apply { file(signing).inputStream().use { load(it) } }
        signingConfigs.create("release") {
            storeFile = file(props.getProperty("storeFile"))
            storePassword = props.getProperty("storePassword")
            keyAlias = props.getProperty("keyAlias")
            keyPassword = props.getProperty("keyPassword")
        }
    }

    buildTypes {
        release {
            // The kernel is built for these phones only. JNA brings its own part for every
            // other processor, and with those the APK would install there and then crash.
            ndk { abiFilters += "arm64-v8a" }
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }

    buildFeatures {
        compose = true
        buildConfig = true
        // Between the pages' process and the VPN's.
        aidl = true
    }

    testOptions {
        unitTests.isIncludeAndroidResources = true
        // All of them run in one process, which keeps the screens Robolectric made.
        unitTests.all { it.maxHeapSize = "2g" }
    }

    // The kernel library and its Kotlin bindings, built by scripts/build-android.sh
    // into the repository's target/android.
    sourceSets.getByName("main") {
        for (part in listOf("common", "mobile", "android")) {
            assets.directories += rootProject.file("../../tools/licenses/generated/$part").path
        }
        kotlin.directories += kernelOutput.dir("kotlin").asFile.path
        jniLibs.directories += kernelOutput.dir("jniLibs").asFile.path
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_21
    }
}

/** Packs the kernel's configuration schema for the sample kernel, which answers `config.schema` with it. */
abstract class CopyConfigSchema : DefaultTask() {
    @get:InputFile
    abstract val schema: RegularFileProperty

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val translations: ConfigurableFileCollection

    @get:OutputDirectory
    abstract val output: DirectoryProperty

    @TaskAction
    fun copy() {
        val out = output.get().asFile
        out.mkdirs()
        val labels = out.resolve("schema-text.json")
        translations.files.singleOrNull()?.copyTo(labels, overwrite = true) ?: labels.delete()
        schema.get().asFile.copyTo(out.resolve("config-schema.json"), overwrite = true)
    }
}

val copyConfigSchema = tasks.register<CopyConfigSchema>("copyConfigSchema") {
    translations.from(rootProject.fileTree("..") { include("schema-text.json") })
    schema = rootProject.layout.projectDirectory.file("../../crates/config/schema/config.json")
}

/** Stops early, with what to do, when the kernel library has not been built. */
val checkKernelLibrary = tasks.register("checkKernelLibrary") {
    val bindings = kernelOutput.file("kotlin/dev/rivulet/embed/rivulet_embed.kt").asFile
    doLast {
        check(bindings.exists()) {
            "The kernel library is missing: run scripts/build-android.sh in the repository first."
        }
    }
}
tasks.named("preBuild") { dependsOn(checkKernelLibrary) }

androidComponents {
    onVariants { variant ->
        if (updates) variant.sources.manifests.addStaticManifestFile("src/updates/AndroidManifest.xml")
        variant.sources.assets?.addGeneratedSourceDirectory(copyConfigSchema, CopyConfigSchema::output)
    }
}

dependencies {
    implementation(project(":control"))
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.compose.icons)
    implementation(libs.compose.ui.tooling.preview)
    // The glass of the bottom bar.
    implementation(libs.backdrop)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.navigation.compose)
    implementation(libs.core.ktx)
    implementation(libs.coroutines.android)
    // Reads pairing codes from the camera; needs no Google services.
    implementation(libs.zxing)
    // The bindings load the library with JNA; the AAR carries JNA's own native part.
    implementation(libs.jna) { artifact { type = "aar" } }
    debugImplementation(libs.compose.ui.tooling)

    implementation(libs.lifecycle.viewmodel.compose)

    testImplementation(libs.junit)
    testImplementation(libs.coroutines.test)
    // The back stack tests run the real activity under Robolectric.
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.compose.ui.test.junit4)
    debugImplementation(libs.compose.ui.test.manifest)
}

tasks.withType<Test>().configureEach {
    // Without these a changed sample would pass on the last run's result.
    listOf("apps/fixtures", "crates/control/schema", "crates/config/schema", "examples").forEach { inputs.dir(rootDir.resolve("../../$it")).withPathSensitivity(PathSensitivity.RELATIVE) }
    // Each replay is a fresh output of the isolated engine experiments.
    providers.environmentVariable("RIVULET_INSIGHT_REPLAY").orNull?.let { path ->
        inputs.file(path)
        environment("RIVULET_INSIGHT_REPLAY", path)
        // Never reuse a result without exercising this run's control replies.
        outputs.upToDateWhen { false }
        outputs.doNotCacheIf("Requires live replay acknowledgment") { true }
        providers.environmentVariable("RIVULET_INSIGHT_ACK").orNull?.let { environment("RIVULET_INSIGHT_ACK", it) }
    }
    // Tests read the schemas from the repository.
    systemProperty("rivulet.repo", rootDir.resolve("../..").canonicalPath)
}
