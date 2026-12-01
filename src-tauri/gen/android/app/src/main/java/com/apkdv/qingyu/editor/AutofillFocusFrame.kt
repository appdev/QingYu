package com.apkdv.qingyu.editor

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.view.View
import android.view.autofill.AutofillManager
import android.widget.FrameLayout

/**
 * 包住 WebView，在自动填充下拉显示期间替它挡掉窗口失焦。
 *
 * Bitwarden 这类密码管理器的下拉是一个能拿焦点的子窗口，它一弹出，Activity 窗口就失去窗口焦点，
 * Chromium WebView 收到后会主动收起键盘，可输入框其实还在编辑。表现是冷启动后第一次在登录框打字，
 * 打完第一个字键盘就收起、弹窗跟着掉下去。做法参考 eimir 的 AutofillFocusGate（baerenmarke90/eimir#2261）。
 *
 * 小米 HyperOS 上，打字时下拉会在同一毫秒内先报显示再报隐藏，窗口失焦要晚十几毫秒才到，
 * 所以下拉刚关掉的一小段时间里也先扣住失焦。扣住的失焦过一会儿再看：窗口真的还没焦点
 * （切后台、拉通知栏等）就补发给 WebView，免得它一直以为自己有焦点。
 */
class AutofillFocusFrame(context: Context) : FrameLayout(context) {
  private var suggestionsShown = false
  private var suggestionsHiddenAt = 0L
  private var lossHeld = false
  private var autofillManager: AutofillManager? = null
  private var autofillCallback: AutofillManager.AutofillCallback? = null
  private val replayLoss = Runnable {
    if (!lossHeld || suggestionsShown) return@Runnable
    lossHeld = false
    if (!hasWindowFocus()) super.dispatchWindowFocusChanged(false)
  }

  override fun onAttachedToWindow() {
    super.onAttachedToWindow()
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val manager = context.getSystemService(AutofillManager::class.java) ?: return
    val callback = object : AutofillManager.AutofillCallback() {
      override fun onAutofillEvent(view: View, event: Int) = onSuggestions(event)
      // WebView 报给系统的是虚拟节点，走这个重载。
      override fun onAutofillEvent(view: View, virtualId: Int, event: Int) = onSuggestions(event)
    }
    manager.registerCallback(callback)
    autofillManager = manager
    autofillCallback = callback
  }

  override fun onDetachedFromWindow() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      autofillCallback?.let { autofillManager?.unregisterCallback(it) }
    }
    removeCallbacks(replayLoss)
    autofillManager = null
    autofillCallback = null
    suggestionsShown = false
    lossHeld = false
    super.onDetachedFromWindow()
  }

  override fun dispatchWindowFocusChanged(hasFocus: Boolean) {
    if (hasFocus) {
      lossHeld = false
      removeCallbacks(replayLoss)
      super.dispatchWindowFocusChanged(true)
      return
    }
    val justHidden = SystemClock.uptimeMillis() - suggestionsHiddenAt < SETTLE_MS
    if (suggestionsShown || justHidden) {
      lossHeld = true
      if (!suggestionsShown) postReplay()
      return
    }
    super.dispatchWindowFocusChanged(false)
  }

  private fun onSuggestions(event: Int) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    when (event) {
      AutofillManager.AutofillCallback.EVENT_INPUT_SHOWN -> {
        suggestionsShown = true
        removeCallbacks(replayLoss)
      }
      AutofillManager.AutofillCallback.EVENT_INPUT_HIDDEN,
      AutofillManager.AutofillCallback.EVENT_INPUT_UNAVAILABLE -> {
        suggestionsShown = false
        suggestionsHiddenAt = SystemClock.uptimeMillis()
        if (lossHeld) postReplay()
      }
    }
  }

  private fun postReplay() {
    removeCallbacks(replayLoss)
    postDelayed(replayLoss, SETTLE_MS)
  }

  private companion object {
    // 实测失焦比「下拉隐藏」晚约 20ms、焦点约 50ms 内回来，留足余量。
    const val SETTLE_MS = 300L
  }
}
