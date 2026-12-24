package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import android.view.InputDevice
import android.view.KeyEvent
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

    @Test fun tvKeysAreLimitedToNavigation() {
        assertEquals(AccessibilityService.GLOBAL_ACTION_DPAD_DOWN, tvKey("DPAD_DOWN"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_DPAD_CENTER, tvKey("ok"))
        assertEquals(AccessibilityService.GLOBAL_ACTION_BACK, tvKey("Back"))
        assertThrows(Denied::class.java) { tvKey("POWER") }
        assertThrows(Denied::class.java) { tvKey("left+right") }
    }

    @Test fun hdmiRemotesMayHaveVirtualDeviceIds() {
        assertTrue(isLocalDirection(-1, InputDevice.SOURCE_HDMI, KeyEvent.KEYCODE_DPAD_CENTER))
        assertTrue(isLocalDirection(7, InputDevice.SOURCE_DPAD, KeyEvent.KEYCODE_DPAD_UP))
        assertFalse(isLocalDirection(-1, InputDevice.SOURCE_KEYBOARD, KeyEvent.KEYCODE_DPAD_UP))
        assertFalse(isLocalDirection(-1, InputDevice.SOURCE_DPAD, KeyEvent.KEYCODE_DPAD_DOWN))
        assertFalse(isLocalDirection(7, InputDevice.SOURCE_HDMI, KeyEvent.KEYCODE_VOLUME_UP))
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
}
