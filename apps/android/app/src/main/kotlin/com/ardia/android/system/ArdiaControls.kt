package com.ardia.android.system

import android.app.PendingIntent
import android.content.Context
import android.service.controls.Control
import android.service.controls.ControlsProviderService
import android.service.controls.templates.StatelessTemplate
import android.service.controls.actions.ControlAction
import com.ardia.android.R
import com.ardia.appmodel.SystemLink
import java.util.concurrent.Flow
import java.util.function.Consumer

object ArdiaControls {
    fun controls(context: Context): List<Control> =
        listOf(
        control(context, "search", context.getString(R.string.tile_search), SystemLink.Search(null), 41),
        control(context, "voice", context.getString(R.string.tile_voice_search), SystemLink.VoiceSearch, 42),
        control(context, "incognito", context.getString(R.string.tile_incognito), SystemLink.Incognito, 43),
        control(context, "downloads", context.getString(R.string.tile_downloads), SystemLink.Downloads, 44),
        )

    private fun control(context: Context, id: String, title: String, link: SystemLink, requestCode: Int): Control {
        val intent = IncomingLinks.intentFor(context, link)
        val pending = PendingIntent.getActivity(
            context,
            requestCode,
            intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return Control.StatefulBuilder(id, pending)
            .setTitle(title)
            .setStructure("Ardia")
            .setDeviceType(0)
            .setStatus(Control.STATUS_OK)
            .setControlTemplate(StatelessTemplate(id))
            .build()
    }
}

class ArdiaControlsService : ControlsProviderService() {
    override fun createPublisherFor(controlIds: MutableList<String>): Flow.Publisher<Control> =
        EmissionPublisher(completeAfterEmit = false) { ArdiaControls.controls(this).filter { it.controlId in controlIds } }

    override fun createPublisherForAllAvailable(): Flow.Publisher<Control> =
        EmissionPublisher(completeAfterEmit = true) { ArdiaControls.controls(this) }

    override fun createPublisherForSuggested(): Flow.Publisher<Control> =
        EmissionPublisher(completeAfterEmit = true) { ArdiaControls.controls(this) }

    override fun performControlAction(controlId: String, action: ControlAction, response: Consumer<Int>) {
        val control = ArdiaControls.controls(this).firstOrNull { it.controlId == controlId }
        val sent = runCatching { control?.appIntent?.send() }.isSuccess && control != null
        response.accept(if (sent) ControlAction.RESPONSE_OK else ControlAction.RESPONSE_FAIL)
    }
}

private class EmissionPublisher(
    private val completeAfterEmit: Boolean,
    private val controls: () -> List<Control>,
) : Flow.Publisher<Control> {
    override fun subscribe(subscriber: Flow.Subscriber<in Control>) {
        val subscription = EmissionSubscription(subscriber, controls(), completeAfterEmit)
        subscriber.onSubscribe(subscription)
    }
}

private class EmissionSubscription(
    private val subscriber: Flow.Subscriber<in Control>,
    private val controls: List<Control>,
    private val completeAfterEmit: Boolean,
) : Flow.Subscription {
    private var index = 0
    private var cancelled = false
    private var finished = false

    override fun request(count: Long) {
        if (cancelled || finished || count <= 0) return
        var remaining = count
        while (remaining > 0 && index < controls.size && !cancelled) {
            subscriber.onNext(controls[index])
            index++
            remaining--
        }
        if (!cancelled && index >= controls.size) {
            finished = true
            if (completeAfterEmit) subscriber.onComplete()
        }
    }

    override fun cancel() {
        cancelled = true
    }
}
