# Network (the Ethernet agent)

GVWMAIN's Ethernet agent (ethagent.c) sent and received Ethernet frames through its EVD.386
driver over NDIS or ODI, so GlobalView could reach XNS servers: Clearinghouse and
Authentication, file, print and mail services, and the boot service for the Installer. The
port's agent (`mesa::agents::NetworkAgent`) does the same with one of two host networks:

* **NetHub**: Dodo's virtual Ethernet (github.com/devhawala/dodo). GlobalView connects to the
  hub over TCP; every machine attached to it sees the frames: Dodo XNS servers, Darkstar,
  Dwarf, other GlobalViews. Works the same on Windows, macOS and Linux, with no privileges.
* **PCap**: a real network interface through Npcap (Windows) or libpcap (Linux, macOS), for real
  Xerox machines or XNS servers on the LAN. The interface is opened in promiscuous mode
  because the workstation's Ethernet address is its processor ID, not the interface's address,
  and capturing needs administrator rights (Linux: root or `cap_net_raw,cap_net_admin`;
  macOS: access to /dev/bpf*). Npcap is installed from npcap.com.

## GVWIN.INI

```ini
[Network]
Network_Type=NetHub        ; None (default), NetHub or PCap (GVWin's NDIS, ODI and XNS mean PCap)
NetHubHost=localhost       ; NetHub
NetHubPort=3333
Device=eth0                ; PCap: the interface (default: the first one that is up, not loopback);
                           ; on Windows a name like \Device\NPF_{...}

[Processor]
ID=1000FF123476            ; the workstation's Ethernet address: unique on the network
```

A network that cannot be opened is reported on the terminal and GlobalView runs without one.

## The agent

FCB (15 words): receive and transmit IOCB chains, their interrupt selectors, stopAgent,
receiveStopped, transmitStopped, hearSelf, the processor ID and packetsMissed. Each call takes
the receive buffers Pilot added and sends the whole transmit chain (frames above 1536 bytes get
"packet too long"), then raises the transmit interrupt. Frames from the network for the
processor ID, broadcast or multicast go into the next receive buffer (two bytes to a word,
first byte high) with the receive interrupt; without a free buffer, packetsMissed counts them.

## Trying it with Dodo

```bash
java -cp dodoserver-and-nethub.jar dev.hawala.hub.NetHub &
java -cp dodoserver-and-nethub.jar dev.hawala.xns.DodoServer &
```
With Dodo's sample configuration (domain `dev:hawala`, user `guest`, password `guest`) and the
INI above, GlobalView finds the Clearinghouse while booting, and logging on as guest with
domain `dev` and organization `hawala` authenticates against Dodo and looks up the home file
service fs1.
