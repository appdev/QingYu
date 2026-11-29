package com.apkdv.qingyu.editor

import android.annotation.SuppressLint
import android.content.Intent
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.text.Editable
import android.text.InputType
import android.text.TextUtils
import android.text.TextWatcher
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.regex.Pattern

class ShareActivity : AppCompatActivity() {
  private data class SharePayload(
    val title: String,
    val text: String,
    val url: String?,
  )

  private data class FolderOption(
    val id: String,
    val name: String,
  )

  private var dialog: BottomSheetDialog? = null
  private var selectedTarget: String = TARGET_MEMO
  private var selectedFolderId: String = DEFAULT_FOLDER_ID
  private var folders: List<FolderOption> = emptyList()

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)

    val payload = extractPayload(intent)
    if (payload == null) {
      Toast.makeText(this, R.string.share_empty_error, Toast.LENGTH_SHORT).show()
      finish()
      return
    }

    val prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
    selectedTarget = prefs.getString(PREF_TARGET, TARGET_MEMO)
      ?.takeIf { it == TARGET_MEMO || it == TARGET_NOTE }
      ?: TARGET_MEMO

    folders = loadFolders()
    val savedFolder = prefs.getString(PREF_FOLDER_ID, DEFAULT_FOLDER_ID)
    selectedFolderId = folders.firstOrNull { it.id == savedFolder }?.id ?: folders.first().id

    showShareSheet(payload)
  }

  private fun loadFolders(): List<FolderOption> {
    val fallback = listOf(FolderOption(DEFAULT_FOLDER_ID, getString(R.string.share_default_folder)))
    val file = File(File(dataDir, INBOX_DIR_NAME), FOLDERS_FILE_NAME)
    if (!file.exists()) return fallback
    return runCatching {
      val array = JSONArray(file.readText(Charsets.UTF_8))
      val list = mutableListOf<FolderOption>()
      for (i in 0 until array.length()) {
        val obj = array.optJSONObject(i) ?: continue
        val id = obj.optString("id").trim()
        val name = obj.optString("name").trim()
        if (id.isNotEmpty() && name.isNotEmpty()) {
          list.add(FolderOption(id, name))
        }
      }
      if (list.isEmpty()) fallback else list
    }.getOrDefault(fallback)
  }

  private fun extractPayload(intent: Intent?): SharePayload? {
    if (intent?.action != Intent.ACTION_SEND) return null
    val rawText = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim().orEmpty()
    val rawSubject = intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT)?.toString()?.trim().orEmpty()
    val rawTitle = intent.getCharSequenceExtra(Intent.EXTRA_TITLE)?.toString()?.trim().orEmpty()
    val title = rawSubject.ifEmpty { rawTitle }
    if (rawText.isEmpty() && title.isEmpty()) return null

    val url = findFirstUrl(rawText)
    val text = if (url != null && rawText == url) "" else rawText
    return SharePayload(title = title, text = text, url = url)
  }

  private fun findFirstUrl(text: String): String? {
    if (text.isEmpty()) return null
    val matcher = URL_PATTERN.matcher(text)
    if (!matcher.find()) return null
    return matcher.group()?.trimEnd('.', ',', ';', ')', ']', '>', '，', '。', '；', '）')
  }

  @SuppressLint("ClickableViewAccessibility")
  private fun attachPressScale(view: View) {
    view.setOnTouchListener { target, event ->
      if (!target.isEnabled) return@setOnTouchListener false
      when (event.action) {
        MotionEvent.ACTION_DOWN -> target.animate().scaleX(0.97f).scaleY(0.97f).setDuration(120).start()
        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> target.animate().scaleX(1f).scaleY(1f).setDuration(120).start()
      }
      false
    }
  }

  private fun showShareSheet(payload: SharePayload) {
    // 严格复用 src/palette.json 与 src/buttons.css 的移动端色值与按钮规范
    val dark = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
    val surfaceBg = Color.parseColor(if (dark) "#1C1C1E" else "#FFFFFF")
    val fieldBg = Color.parseColor(if (dark) "#36322E" else "#F2EAE1")
    val inkColor = Color.parseColor(if (dark) "#F6EFE7" else "#2A1D10")
    val mutedColor = Color.parseColor(if (dark) "#BCB0A3" else "#74604C")
    val linkColor = Color.parseColor(if (dark) "#F4AD33" else "#A85700")
    val primaryFill = Color.parseColor(if (dark) "#FFFFFF" else "#BB5B05")
    val primaryInk = Color.parseColor(if (dark) "#000000" else "#FFFFFF")
    val disabledFill = Color.parseColor(if (dark) "#2EFFFFFF" else "#218A4A1C")
    val disabledInk = Color.parseColor(if (dark) "#B0A498" else "#6A5743")
    val segmentBg = Color.parseColor(if (dark) "#2C2C2E" else "#F2F2F2")
    val segmentActiveBg = Color.parseColor(if (dark) "#3A3836" else "#FFFFFF")

    fun dp(value: Int): Int = TypedValue.applyDimension(
      TypedValue.COMPLEX_UNIT_DIP,
      value.toFloat(),
      resources.displayMetrics,
    ).toInt()

    fun roundedBg(color: Int, radiusDp: Int): GradientDrawable = GradientDrawable().apply {
      setColor(color)
      cornerRadius = dp(radiusDp).toFloat()
    }

    val sheet = BottomSheetDialog(this)
    dialog = sheet
    sheet.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)

    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      background = GradientDrawable().apply {
        setColor(surfaceBg)
        val r = dp(20).toFloat()
        cornerRadii = floatArrayOf(r, r, r, r, 0f, 0f, 0f, 0f)
      }
      setPadding(dp(18), dp(12), dp(18), dp(18))
    }

    // 顶部拖动手柄
    val handle = View(this).apply {
      background = roundedBg(if (dark) Color.parseColor("#4A4642") else Color.parseColor("#D8D1C9"), 2)
      layoutParams = LinearLayout.LayoutParams(dp(36), dp(4)).apply {
        gravity = Gravity.CENTER_HORIZONTAL
        bottomMargin = dp(8)
      }
    }
    root.addView(handle)

    // 标题栏：左侧 quiet-button「取消」，居中标题
    val header = FrameLayout(this).apply {
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        dp(44),
      ).apply { bottomMargin = dp(10) }
    }

    val cancelBtn = TextView(this).apply {
      text = getString(R.string.share_cancel)
      setTextColor(mutedColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
      gravity = Gravity.CENTER_VERTICAL
      minHeight = dp(44)
      setPadding(dp(9), 0, dp(9), 0)
      layoutParams = FrameLayout.LayoutParams(
        ViewGroup.LayoutParams.WRAP_CONTENT,
        dp(44),
        Gravity.START or Gravity.CENTER_VERTICAL,
      )
      setOnClickListener { sheet.dismiss() }
    }
    attachPressScale(cancelBtn)

    val titleLabel = TextView(this).apply {
      text = getString(R.string.share_sheet_title)
      setTextColor(inkColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
      setTypeface(typeface, Typeface.BOLD)
      gravity = Gravity.CENTER
      layoutParams = FrameLayout.LayoutParams(
        ViewGroup.LayoutParams.WRAP_CONTENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
        Gravity.CENTER,
      )
    }

    header.addView(cancelBtn)
    header.addView(titleLabel)
    root.addView(header)

    // 目标切换：随记 / 笔记
    val segmentRow = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      background = roundedBg(segmentBg, 14)
      setPadding(dp(4), dp(4), dp(4), dp(4))
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        dp(44),
      ).apply { bottomMargin = dp(12) }
    }

    val memoTab = TextView(this).apply {
      text = getString(R.string.share_target_memo)
      gravity = Gravity.CENTER
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
      layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f)
    }

    val noteTab = TextView(this).apply {
      text = getString(R.string.share_target_note)
      gravity = Gravity.CENTER
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
      layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f)
    }

    segmentRow.addView(memoTab)
    segmentRow.addView(noteTab)
    root.addView(segmentRow)

    // 可滚动编辑区
    val scroll = ScrollView(this).apply {
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
      )
      isFillViewport = true
    }

    val contentBox = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
    }

    // 文件夹选择行（仅笔记模式显示）
    val folderRow = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      gravity = Gravity.CENTER_VERTICAL
      background = roundedBg(fieldBg, 14)
      setPadding(dp(14), 0, dp(14), 0)
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        dp(44),
      ).apply { bottomMargin = dp(10) }
    }

    val folderPrefix = TextView(this).apply {
      text = getString(R.string.share_folder_label)
      setTextColor(mutedColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
    }

    val folderValue = TextView(this).apply {
      setTextColor(inkColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
      gravity = Gravity.END or Gravity.CENTER_VERTICAL
      maxLines = 1
      ellipsize = TextUtils.TruncateAt.MIDDLE
      layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
        marginStart = dp(12)
        marginEnd = dp(6)
      }
    }

    val folderChevron = TextView(this).apply {
      text = "▾"
      setTextColor(mutedColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
    }

    folderRow.addView(folderPrefix)
    folderRow.addView(folderValue)
    folderRow.addView(folderChevron)
    attachPressScale(folderRow)
    contentBox.addView(folderRow)

    val titleInput = EditText(this).apply {
      hint = getString(R.string.share_title_hint)
      setText(payload.title)
      setTextColor(inkColor)
      setHintTextColor(mutedColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      setTypeface(typeface, Typeface.BOLD)
      inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
      isSingleLine = true
      background = roundedBg(fieldBg, 14)
      setPadding(dp(14), dp(12), dp(14), dp(12))
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
      ).apply { bottomMargin = dp(10) }
    }
    contentBox.addView(titleInput)

    val bodyInput = EditText(this).apply {
      hint = getString(R.string.share_body_hint)
      setText(payload.text)
      setTextColor(inkColor)
      setHintTextColor(mutedColor)
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
      gravity = Gravity.TOP or Gravity.START
      inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
      minLines = 4
      maxLines = 8
      background = roundedBg(fieldBg, 14)
      setPadding(dp(14), dp(12), dp(14), dp(12))
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
      ).apply { bottomMargin = if (payload.url != null) dp(10) else 0 }
    }
    contentBox.addView(bodyInput)

    if (payload.url != null) {
      val urlChip = TextView(this).apply {
        text = payload.url
        setTextColor(linkColor)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.MIDDLE
        background = roundedBg(fieldBg, 12)
        setPadding(dp(12), dp(10), dp(12), dp(10))
        layoutParams = LinearLayout.LayoutParams(
          ViewGroup.LayoutParams.MATCH_PARENT,
          ViewGroup.LayoutParams.WRAP_CONTENT,
        )
      }
      contentBox.addView(urlChip)
    }

    scroll.addView(contentBox)
    root.addView(scroll)

    // 底部主操作按钮：对齐 button primary-button button-big button-wide（50dp 高、14dp 圆角、17sp 粗体、无阴影）
    val saveBtn = Button(this).apply {
      isAllCaps = false
      setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
      typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
      minHeight = dp(50)
      minimumHeight = dp(50)
      setPadding(dp(24), 0, dp(24), 0)
      elevation = 0f
      stateListAnimator = null
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        dp(50),
      ).apply { topMargin = dp(14) }
    }
    attachPressScale(saveBtn)
    root.addView(saveBtn)

    fun updateFolderLabel() {
      val current = folders.firstOrNull { it.id == selectedFolderId } ?: folders.first()
      folderValue.text = current.name
    }

    fun updateTargetUi() {
      val isMemo = selectedTarget == TARGET_MEMO
      memoTab.background = if (isMemo) roundedBg(segmentActiveBg, 10) else null
      memoTab.setTextColor(if (isMemo) inkColor else mutedColor)
      noteTab.background = if (!isMemo) roundedBg(segmentActiveBg, 10) else null
      noteTab.setTextColor(if (!isMemo) inkColor else mutedColor)
      folderRow.visibility = if (isMemo) View.GONE else View.VISIBLE
      titleInput.visibility = if (isMemo) View.GONE else View.VISIBLE
      saveBtn.text = getString(if (isMemo) R.string.share_save_to_memo else R.string.share_save_to_note)
    }

    fun updateSaveEnabled() {
      val hasContent = bodyInput.text.toString().trim().isNotEmpty() ||
        titleInput.text.toString().trim().isNotEmpty() ||
        !payload.url.isNullOrEmpty()
      saveBtn.isEnabled = hasContent
      saveBtn.background = roundedBg(if (hasContent) primaryFill else disabledFill, 14)
      saveBtn.setTextColor(if (hasContent) primaryInk else disabledInk)
    }

    val watcher = object : TextWatcher {
      override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
      override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
      override fun afterTextChanged(s: Editable?) { updateSaveEnabled() }
    }
    titleInput.addTextChangedListener(watcher)
    bodyInput.addTextChangedListener(watcher)

    folderRow.setOnClickListener {
      val pickerSheet = BottomSheetDialog(this)
      val pickerRoot = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = GradientDrawable().apply {
          setColor(surfaceBg)
          val r = dp(20).toFloat()
          cornerRadii = floatArrayOf(r, r, r, r, 0f, 0f, 0f, 0f)
        }
        setPadding(dp(18), dp(12), dp(18), dp(18))
      }

      val pickerHandle = View(this).apply {
        background = roundedBg(if (dark) Color.parseColor("#4A4642") else Color.parseColor("#D8D1C9"), 2)
        layoutParams = LinearLayout.LayoutParams(dp(36), dp(4)).apply {
          gravity = Gravity.CENTER_HORIZONTAL
          bottomMargin = dp(8)
        }
      }
      pickerRoot.addView(pickerHandle)

      val pickerHeader = FrameLayout(this).apply {
        layoutParams = LinearLayout.LayoutParams(
          ViewGroup.LayoutParams.MATCH_PARENT,
          dp(44),
        ).apply { bottomMargin = dp(10) }
      }

      val pickerCancel = TextView(this).apply {
        text = getString(R.string.share_cancel)
        setTextColor(mutedColor)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        gravity = Gravity.CENTER_VERTICAL
        minHeight = dp(44)
        setPadding(dp(9), 0, dp(9), 0)
        layoutParams = FrameLayout.LayoutParams(
          ViewGroup.LayoutParams.WRAP_CONTENT,
          dp(44),
          Gravity.START or Gravity.CENTER_VERTICAL,
        )
        setOnClickListener { pickerSheet.dismiss() }
      }
      attachPressScale(pickerCancel)

      val pickerTitle = TextView(this).apply {
        text = getString(R.string.share_pick_folder)
        setTextColor(inkColor)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
        setTypeface(typeface, Typeface.BOLD)
        gravity = Gravity.CENTER
        layoutParams = FrameLayout.LayoutParams(
          ViewGroup.LayoutParams.WRAP_CONTENT,
          ViewGroup.LayoutParams.WRAP_CONTENT,
          Gravity.CENTER,
        )
      }

      pickerHeader.addView(pickerCancel)
      pickerHeader.addView(pickerTitle)
      pickerRoot.addView(pickerHeader)

      val listScroll = ScrollView(this).apply {
        layoutParams = LinearLayout.LayoutParams(
          ViewGroup.LayoutParams.MATCH_PARENT,
          ViewGroup.LayoutParams.WRAP_CONTENT,
        )
      }

      val cardGroup = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = roundedBg(fieldBg, 14)
      }

      val dividerColor = Color.parseColor(if (dark) "#21FFFFFF" else "#17000000")
      val brandColor = Color.parseColor(if (dark) "#F4AD33" else "#D96A06")

      folders.forEachIndexed { index, folder ->
        if (index > 0) {
          val divider = View(this).apply {
            setBackgroundColor(dividerColor)
            layoutParams = LinearLayout.LayoutParams(
              ViewGroup.LayoutParams.MATCH_PARENT,
              maxOf(1, (resources.displayMetrics.density * 0.5f).toInt()),
            ).apply {
              marginStart = dp(16)
              marginEnd = dp(16)
            }
          }
          cardGroup.addView(divider)
        }

        val selected = folder.id == selectedFolderId
        val row = LinearLayout(this).apply {
          orientation = LinearLayout.HORIZONTAL
          gravity = Gravity.CENTER_VERTICAL
          minimumHeight = dp(48)
          setPadding(dp(16), dp(12), dp(16), dp(12))
          setOnClickListener {
            selectedFolderId = folder.id
            updateFolderLabel()
            pickerSheet.dismiss()
          }
        }

        val nameView = TextView(this).apply {
          text = folder.name
          setTextColor(inkColor)
          setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
          typeface = if (selected) Typeface.create("sans-serif-medium", Typeface.BOLD) else Typeface.DEFAULT
          maxLines = 1
          ellipsize = TextUtils.TruncateAt.MIDDLE
          layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }

        val checkView = TextView(this).apply {
          text = if (selected) "✓" else ""
          setTextColor(brandColor)
          setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
          setTypeface(typeface, Typeface.BOLD)
          gravity = Gravity.END or Gravity.CENTER_VERTICAL
          layoutParams = LinearLayout.LayoutParams(dp(24), ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            marginStart = dp(8)
          }
        }

        row.addView(nameView)
        row.addView(checkView)
        attachPressScale(row)
        cardGroup.addView(row)
      }

      listScroll.addView(cardGroup)
      pickerRoot.addView(listScroll)

      ViewCompat.setOnApplyWindowInsetsListener(pickerRoot) { view, insets ->
        val bottom = insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom
        view.setPadding(dp(18), dp(12), dp(18), dp(18) + bottom)
        insets
      }

      pickerSheet.setContentView(pickerRoot)
      pickerSheet.setOnShowListener {
        val container = pickerSheet.findViewById<FrameLayout>(com.google.android.material.R.id.design_bottom_sheet)
        if (container != null) {
          container.backgroundTintList = ColorStateList.valueOf(Color.TRANSPARENT)
          container.setBackgroundColor(Color.TRANSPARENT)
          BottomSheetBehavior.from(container).apply {
            state = BottomSheetBehavior.STATE_EXPANDED
            skipCollapsed = true
          }
        }
      }
      pickerSheet.show()
    }

    memoTab.setOnClickListener {
      selectedTarget = TARGET_MEMO
      updateTargetUi()
    }
    noteTab.setOnClickListener {
      selectedTarget = TARGET_NOTE
      updateTargetUi()
    }

    saveBtn.setOnClickListener {
      val text = bodyInput.text.toString().trim()
      val title = if (selectedTarget == TARGET_NOTE) {
        titleInput.text.toString().trim().ifEmpty { null }
      } else {
        payload.title.ifEmpty { null }
      }
      if (text.isEmpty() && title.isNullOrEmpty() && payload.url.isNullOrEmpty()) return@setOnClickListener

      runCatching {
        writeInboxItem(
          target = selectedTarget,
          folderId = if (selectedTarget == TARGET_NOTE) selectedFolderId else null,
          title = title,
          text = text,
          url = payload.url,
        )
        getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
          .edit()
          .putString(PREF_TARGET, selectedTarget)
          .putString(PREF_FOLDER_ID, selectedFolderId)
          .apply()
      }.onSuccess {
        val messageRes = if (selectedTarget == TARGET_MEMO) {
          R.string.share_saved_memo
        } else {
          R.string.share_saved_note
        }
        Toast.makeText(this, messageRes, Toast.LENGTH_SHORT).show()
        sheet.dismiss()
      }.onFailure {
        Toast.makeText(this, R.string.share_save_failed, Toast.LENGTH_SHORT).show()
      }
    }

    updateFolderLabel()
    updateTargetUi()
    updateSaveEnabled()

    // 适配底部导航栏/手势条安全区域
    ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
      val bottom = insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom
      view.setPadding(dp(18), dp(12), dp(18), dp(18) + bottom)
      insets
    }

    sheet.setContentView(root)
    sheet.setOnShowListener {
      val container = sheet.findViewById<FrameLayout>(com.google.android.material.R.id.design_bottom_sheet)
      if (container != null) {
        container.backgroundTintList = ColorStateList.valueOf(Color.TRANSPARENT)
        container.setBackgroundColor(Color.TRANSPARENT)
        BottomSheetBehavior.from(container).apply {
          state = BottomSheetBehavior.STATE_EXPANDED
          skipCollapsed = true
        }
      }
    }
    sheet.setOnDismissListener { finish() }
    sheet.show()
  }

  private fun writeInboxItem(
    target: String,
    folderId: String?,
    title: String?,
    text: String,
    url: String?,
  ) {
    val inboxDir = File(dataDir, INBOX_DIR_NAME)
    if (!inboxDir.exists()) inboxDir.mkdirs()

    val id = UUID.randomUUID().toString()
    val now = System.currentTimeMillis()
    val json = JSONObject().apply {
      put("id", id)
      put("target", target)
      if (!folderId.isNullOrEmpty()) put("folderId", folderId)
      if (!title.isNullOrEmpty()) put("title", title)
      put("text", text)
      if (!url.isNullOrEmpty()) put("url", url)
      put("createdAt", now)
    }

    val tmpFile = File(inboxDir, "$now-$id.tmp")
    val finalFile = File(inboxDir, "$now-$id.json")
    tmpFile.writeText(json.toString(), Charsets.UTF_8)
    if (!tmpFile.renameTo(finalFile)) {
      finalFile.writeText(json.toString(), Charsets.UTF_8)
      tmpFile.delete()
    }
  }

  override fun onDestroy() {
    dialog?.setOnDismissListener(null)
    dialog?.dismiss()
    dialog = null
    super.onDestroy()
  }

  companion object {
    private const val INBOX_DIR_NAME = "shared_inbox"
    private const val FOLDERS_FILE_NAME = "folders.json"
    private const val PREFS_NAME = "qingyu_share_prefs"
    private const val PREF_TARGET = "default_target"
    private const val PREF_FOLDER_ID = "default_folder_id"
    private const val DEFAULT_FOLDER_ID = "default"
    private const val TARGET_MEMO = "memo"
    private const val TARGET_NOTE = "note"
    private val URL_PATTERN: Pattern = Pattern.compile("https?://[^\\s<>\"'\\u4e00-\\u9fff]+")
  }
}
