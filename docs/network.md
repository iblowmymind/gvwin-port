# Network (the Ethernet agent)

GVWMAIN's Ethernet agent (ethagent.c) sent and received Ethernet frames through its EVD.386
driver over NDIS or ODI, so GlobalView could reach XNS servers: Clearinghouse and
Authentication, file, print and mail services, and the boot service for the Installer. The
port's agent (`mesa::agents::NetworkAgent`) does the same with one of two host networks:

* **NetHub**: Dodo's virtual Ethernet (github.com/devhawala/dodo). GlobalView connects to the
  hub over TCP; every machine attached to it sees the frames: Dodo XNS servers, Darkstar,
  Dwarf, other GlobalViews. Works the same on Windows, macOS and Linux, with no privileges.
* **Ethernet** (`type = "ethernet"`): a real network interface through Npcap (Windows) or
  libpcap (Linux, macOS), or the network card's own UEFI driver on bare metal, for real
  Xerox machines or XNS servers on the LAN. The interface is opened in promiscuous mode
  because the workstation's Ethernet address is its processor ID, not the interface's address,
  and capturing needs administrator rights (Linux: root or `cap_net_raw,cap_net_admin`;
  macOS: access to /dev/bpf*). Npcap is installed from npcap.com.

## config.toml

```toml
[network]
type = "nethub"            # "none" (default), "nethub" or "ethernet" (pcap; GVWin's NDIS / ODI)
nethub = "localhost:3333"  # nethub: host:port
device = "eth0"            # ethernet: the interface (default: the first one that is up, not
                           # loopback); on Windows a name like \Device\NPF_{...}

[machine]
processor_id = "1000FF123476"   # the workstation's Ethernet address: unique on the network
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
settings above, GlobalView finds the Clearinghouse while booting, and logging on as guest with
domain `dev` and organization `hawala` authenticates against Dodo and looks up the home file
service fs1.

On bare metal NetHub goes over the program's own small TCP/IP stack, with an address from DHCP
or `network.address`, and `nethub` must name the hub by IPv4 address (in QEMU's user network
the host is `10.0.2.2`). Tested that way with Dodo: logging on as `guest:dev:hawala` created a
workspace on fs1. See [Bare metal](baremetal.md).
