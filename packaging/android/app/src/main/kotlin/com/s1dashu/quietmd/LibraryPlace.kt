package com.s1dashu.quietmd

import android.content.Context
import java.io.File

/**
 * Where QingYu's top-level folders live on this phone (docs/design/android.md): `<files>/Documents`,
 * private to QingYu, which the system's Files app and other apps' pickers reach through
 * QuietDocumentsProvider (「轻羽」 / 「QingYu」 in their sidebars). The Rust side asks `documentsDir` at start
 * (src/android.rs) and keeps every top-level folder in it.
 */
object LibraryPlace {
    fun documents(c: Context): File = File(c.filesDir, "Documents")
}
