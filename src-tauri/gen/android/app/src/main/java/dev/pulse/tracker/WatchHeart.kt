package dev.pulse.tracker

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.bluetooth.*
import android.bluetooth.le.*
import android.content.pm.PackageManager
import android.os.*
import java.util.UUID

/** Foreground, opt-in Bluetooth Heart Rate Profile. Never bonds or records a device address. */
@SuppressLint("MissingPermission")
@Suppress("DEPRECATION")
class WatchHeart(private val activity: Activity) {
  companion object {
    private var active: WatchHeart? = null
    fun release(owner: Activity) {
      active?.takeIf { it.activity === owner }?.stop("idle")
    }
    fun decode(bytes: ByteArray): Int? {
      if (bytes.size < 2) return null
      val flags = bytes[0].toInt()
      if (flags and 6 == 4) return null // supports skin contact but lost contact
      var rate = bytes[1].toInt() and 255
      if (flags and 1 != 0) {
        if (bytes.size < 3) return null
        rate += (bytes[2].toInt() and 255) shl 8
      }
      return rate.takeIf { it in 1..300 }
    }
  }
  private val main = Handler(Looper.getMainLooper())
  private fun uuid(short: String) = UUID.fromString("0000$short-0000-1000-8000-00805f9b34fb")
  private var direct = false
  private fun ml(part:Int)=UUID.fromString("6a4e"+part.toString(16)+"-667b-11e3-949a-0800200c9a66")
  private var link: GarminLink? = null
  val steps get() = link?.steps
  val transfer get() = link?.status
  private val clearRate = Runnable { bpm=null }
  private val poll = object: Runnable {
    override fun run() {
      if (link==null) return
      runCatching { link?.poll() }.onFailure { stop("failed") }
      if (link!=null) main.postDelayed(this,60000)
    }
  }
  private var state = "idle"
  private var scan: ScanCallback? = null
  private var scanner: BluetoothLeScanner? = null
  private var connection: BluetoothGatt? = null
  private var dialog: AlertDialog? = null
  private val expiry = Runnable { stop("timeout") }
  var bpm: Int? = null
    private set

  private fun stopScan() {
    scan?.let { runCatching { scanner?.stopScan(it) } }
    scan = null
    scanner = null
  }
  private fun stop(reason: String) {
    main.removeCallbacks(expiry)
    main.removeCallbacks(poll)
    main.removeCallbacks(clearRate)
    link=null
    stopScan()
    dialog?.dismiss()
    dialog = null
    connection?.let { runCatching { it.close() } }
    connection = null
    bpm = null
    state = reason
    if (active === this) active = null
  }

  fun update(action: String?): String {
    if (action == "stop") stop("idle")
    if (action != "start" && action != "direct") return state
    direct=action=="direct"
    active?.stop("idle")
    if (Build.VERSION.SDK_INT < 31) return "unsupported".also { state = it }
    val permissions = arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT)
    if (permissions.any { activity.checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }) {
      activity.requestPermissions(permissions, 7159)
      state = "permission"
      return state
    }
    active = this
    runCatching {
      val adapter = activity.getSystemService(BluetoothManager::class.java)?.adapter
      if (direct) {
        val bonded = adapter?.bondedDevices?.filter { it.name?.contains("tactix",true)==true }.orEmpty()
        if (bonded.isNotEmpty()) {
          state="confirm"
          dialog=AlertDialog.Builder(activity).setTitle("Connect to your watch?")
            .setItems(bonded.map { it.name.take(60) }.toTypedArray()) { _,i -> connect(bonded[i]) }
            .setNegativeButton("Cancel") { _,_ -> stop("idle") }
            .setOnCancelListener { stop("idle") }.show()
          return state
        }
      }
      val reader = adapter?.bluetoothLeScanner ?: return "bluetooth".also { stop(it) }
      scanner = reader
      val cb = object : ScanCallback() {
        override fun onScanFailed(errorCode: Int) { if (scan === this) stop("failed") }
        override fun onScanResult(type: Int, r: ScanResult) {
          if (scan !== this || activity.isFinishing || activity.isDestroyed) return
          val name = r.scanRecord?.deviceName ?: runCatching { r.device.name }.getOrNull() ?: return
          if (!name.contains("tactix",true) && !name.contains("garmin",true)) return
          stopScan()
          state = "confirm"
          dialog = AlertDialog.Builder(activity).setTitle(if (direct) "Connect to Garmin?" else "Connect heart rate?")
            .setMessage(name.take(60)).setPositiveButton("Connect") { _,_ -> connect(r.device) }
            .setNegativeButton("Cancel") { _,_ -> stop("idle") }
            .setOnCancelListener { stop("idle") }.show()
        }
      }
      scan = cb
      state = "scanning"
      reader.startScan(if(direct) emptyList() else listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(uuid("180d"))).build()),
        ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build(), cb)
      main.postDelayed(expiry,30000)
    }.onFailure { stop("failed") }
    return state
  }

  private fun connect(device: BluetoothDevice) {
    state = "connecting"
    main.removeCallbacks(expiry)
    main.postDelayed(expiry,20000)
    val cb = object : BluetoothGattCallback() {
      private var tx: BluetoothGattCharacteristic? = null
      private val queue=ArrayDeque<ByteArray>()
      private var writing=false
      private fun drain(g: BluetoothGatt) {
        if(writing || queue.isEmpty()) return
        val out=checkNotNull(tx)
        out.writeType=if(out.properties and BluetoothGattCharacteristic.PROPERTY_WRITE!=0)
          BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT else BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
        out.value=queue.removeFirst()
        writing=true
        check(g.writeCharacteristic(out))
      }
      override fun onCharacteristicWrite(g:BluetoothGatt,c:BluetoothGattCharacteristic,status:Int)=run(g) {
        check(status==0)
        writing=false
        drain(g)
      }
      private fun run(g: BluetoothGatt, task: () -> Unit) {
        main.post { if (connection === g) runCatching(task).onFailure { stop("failed") } }
      }
      override fun onConnectionStateChange(g: BluetoothGatt, status: Int, next: Int) = run(g) {
        if (status != 0 || next == BluetoothProfile.STATE_DISCONNECTED) stop("disconnected")
        else if (next == BluetoothProfile.STATE_CONNECTED && !g.discoverServices()) stop("failed")
      }
      override fun onServicesDiscovered(g: BluetoothGatt, status: Int) = run(g) {
        check(status == 0)
        val c = if (direct) {
          val service=checkNotNull(g.getService(ml(0x2800)))
          val i=(0..4).first { service.getCharacteristic(ml(0x2810+it))!=null && service.getCharacteristic(ml(0x2820+it))!=null }
          tx=service.getCharacteristic(ml(0x2820+i))
          checkNotNull(service.getCharacteristic(ml(0x2810+i)))
        } else checkNotNull(g.getService(uuid("180d"))?.getCharacteristic(uuid("2a37")))
        check(g.setCharacteristicNotification(c,true))
        val d = checkNotNull(c.getDescriptor(uuid("2902")))
        d.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
        check(g.writeDescriptor(d))
      }
      override fun onDescriptorWrite(g: BluetoothGatt,d: BluetoothGattDescriptor,status: Int) = run(g) {
        check(status==0)
        if (direct) {
          val folder=java.io.File(activity.cacheDir,"pulse-watch")
          folder.mkdirs()
          link=GarminLink({ packet ->
            check(queue.size<128)
            queue.addLast(packet)
            drain(g)
          }, { bytes ->
            check(folder.listFiles().orEmpty().size<16)
            val file=java.io.File.createTempFile("session-", ".part",folder)
            file.writeBytes(bytes)
            check(file.renameTo(java.io.File(folder,file.name+".fit")))
          })
          link?.start()
          main.postDelayed(poll,5000)
          main.removeCallbacks(expiry)
          main.postDelayed(expiry,90000)
        }
      }
      private fun sample(g: BluetoothGatt,bytes: ByteArray) = run(g) {
        if (direct) {
          val session=checkNotNull(link)
          val hr=session.heartUpdates
          session.receive(bytes)
          if (session.heartUpdates!=hr) {
            bpm=session.bpm
            main.removeCallbacks(clearRate)
            main.postDelayed(clearRate,20000)
          }
          if (session.steps!=null || bpm!=null || session.status=="Recent activity check complete") state="live"
          main.removeCallbacks(expiry)
          main.postDelayed(expiry,90000)
          return@run
        }
        bpm = decode(bytes)
        state = if (bpm == null) "contact" else "live"
        main.removeCallbacks(expiry)
        main.postDelayed(expiry,15000)
      }
      override fun onCharacteristicChanged(g: BluetoothGatt,c: BluetoothGattCharacteristic) {
        c.value?.let { sample(g,it.copyOf()) }
      }
      override fun onCharacteristicChanged(g: BluetoothGatt,c: BluetoothGattCharacteristic,value: ByteArray) {
        sample(g,value)
      }
    }
    runCatching { connection = checkNotNull(device.connectGatt(activity,false,cb,BluetoothDevice.TRANSPORT_LE)) }
      .onFailure { stop("failed") }
  }
}
