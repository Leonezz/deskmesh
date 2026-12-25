package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class TvPolicyTest {
    @Test fun packagesAreNamesOnly() {
        assertTrue(validPackage("org.jellyfin.androidtv"))
        assertTrue(validPackage("example.tv_2"))
        for (name in listOf("", ".tv", "org..tv", "tv.", "../tv", "-a", "app tv", "a;id", "tv.4", "a".repeat(256))) {
            assertFalse(name, validPackage(name))
        }
    }

    @Test fun tvKeysSupportGlobalNavigationAndSystemActions() {
        assertEquals(AccessibilityService.GLOBAL_ACTION_DPAD_DOWN, tvKey("DPAD_DOWN"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_DPAD_CENTER, tvKey("ok"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_DPAD_CENTER, tvKey("select"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_BACK, tvKey("Back"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_BACK, tvKey("esc"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_RECENTS, tvKey("recents"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS, tvKey("notifications"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS, tvKey("quick_settings"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_POWER_DIALOG, tvKey("power_dialog"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN, tvKey("lock_screen"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_ACCESSIBILITY_ALL_APPS, tvKey("all_apps"))
        assertThrows(Denied::class.java) { tvKey("left+right") }
    }

    @Test fun shellCommandCapturesStreamsExitCodeAndTruncation() {
        val ok = runLocalShellCommand("echo hello; echo warn >&2", null, emptyMap(), 5)
        assertEquals(0, ok.exitCode)
        assertEquals("hello\n", ok.stdout)
        assertEquals("warn\n", ok.stderr)
        assertFalse(ok.truncated)

        val fail = runLocalShellCommand("exit 7", null, emptyMap(), 5)
        assertEquals(7, fail.exitCode)

        val big = runLocalShellCommand("head -c 140000 /dev/zero | tr '\\0' 'a'", null, emptyMap(), 5)
        assertEquals(0, big.exitCode)
        assertTrue(big.truncated)
        assertEquals(128 * 1024, big.stdout.length)
    }

    @Test fun normalizedInputStaysInsideTheDisplay() {
        assertEquals(0f, pixel(0.0, 1920), 0f)
        assertEquals(1919f, pixel(1.0, 1920), 0f)
        assertEquals(0f, pixel(1.0, 1), 0f)
        for (value in listOf(Double.NaN, Double.NEGATIVE_INFINITY, -0.001, 1.001)) {
            assertThrows(Denied::class.java) { pixel(value, 1920) }
        }
        assertThrows(Denied::class.java) { pixel(0.5, 0) }
    }

    @Test fun semverComparisonHandlesTagsAndPrereleases() {
        assertTrue(isNewerVersion("0.3.1", "v0.3.2"))
        assertTrue(isNewerVersion("0.3.2-rc.1", "v0.3.2"))
        assertTrue(isNewerVersion("0.3.2", "1.0.0"))
        assertFalse(isNewerVersion("0.3.2", "v0.3.2"))
        assertFalse(isNewerVersion("0.4.0", "v0.3.9"))
        assertFalse(isNewerVersion("0.3.2", "v0.3.2-beta.1"))
        assertFalse(isNewerVersion("0.3.1", "invalid"))
    }

    @Test fun sha256SumsAndNotesParsingMatchReleaseFormat() {
        val digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        val sums = "$digest  DeskMesh-v0.3.2-android-arm64-v8a.apk\n" +
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff *other.apk\n"
        assertEquals(digest, parseSha256Sums(sums, "DeskMesh-v0.3.2-android-arm64-v8a.apk"))
        assertEquals(null, parseSha256Sums(sums, "missing.apk"))
        assertEquals(
            "In-app APK updates\nPersistent background mode",
            summarizeNotes("## What's Changed\n- In-app APK updates\n- Persistent background mode\n**Full Changelog**: https://example.com"),
        )
    }
}
