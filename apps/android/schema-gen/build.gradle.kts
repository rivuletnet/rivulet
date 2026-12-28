plugins {
    alias(libs.plugins.kotlin.jvm)
}

dependencies {
    implementation(libs.serialization.json)
}

// The control protocol's Kotlin types come from the daemon's schema, like the macOS App's
// Swift types and the panel's TypeScript ones. `./gradlew generateSchema` and
// `./gradlew checkSchema` from apps/android run these.
val controlSchema = rootDir.resolve("../../crates/control/schema/control.json")
val generatedTypes = rootDir.resolve("control/src/main/kotlin/dev/rivulet/control/Schema.gen.kt")

fun schemaGen(name: String, check: Boolean, about: String) = tasks.register<JavaExec>(name) {
    group = "rivulet"
    description = about
    classpath = sourceSets["main"].runtimeClasspath
    mainClass = "dev.rivulet.schemagen.MainKt"
    args = listOf("--schema", controlSchema.path, "--out", generatedTypes.path) + if (check) listOf("--check") else emptyList()
}

schemaGen("generateSchema", check = false, about = "Writes the control protocol's Kotlin types from control.json.")
schemaGen("checkSchema", check = true, about = "Fails when the generated control protocol types are out of date.")
