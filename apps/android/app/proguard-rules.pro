# The kernel's bindings are reached through JNA, by name.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
-keep class dev.rivulet.embed.** { *; }
-dontwarn java.awt.**
