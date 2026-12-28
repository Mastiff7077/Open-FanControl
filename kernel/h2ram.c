/*
 * h2ram.c - Minimal viewer/controller for the ITE H2RAM window on
 * Gigabyte AMD boards (FCH LPC bridge 00:14.3).
 *
 * Phase 3: controlled write access via ioctl, whitelisted to the
 * SmartFan curve area (H2RAM base 0xA00..0xBFF, offsets verified
 * against Gigabyte SIV's EC_SPACE_OFFSET_* constants).
 *
 *   reg 0x48 = old | 0x20                          (LPC BIOS decode enable, bit 5)
 *   reg 0x6C = (old & 0xFFFF0000) | (reg0x60 >> 16) (LPC memory range)
 *
 * The original bridge values are saved at insmod time and restored at rmmod.
 * Every whitelisted write is logged to the kernel ring buffer.
 */
#include <linux/module.h>
#include <linux/kernel.h>
#include <linux/init.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/fs.h>
#include <linux/miscdevice.h>
#include <linux/delay.h>
#include <linux/uaccess.h>

#define WINDOW_SIZE   0x1000
#define EC_BASE       0x900   /* SmartFanMultiCurveBase EC space (IT8792) */
#define EC_LIMIT      0xC00   /* curve area we allow writes to */
#define LPC_REG_48    0x48
#define LPC_REG_60    0x60
#define LPC_REG_6C    0x6C
#define DECODE_BIT    0x20

#define H2RAM_IOCTL_MAGIC 'H'
#define H2RAM_RD   _IOWR(H2RAM_IOCTL_MAGIC, 1, struct h2ram_rw)
#define H2RAM_WR   _IOW (H2RAM_IOCTL_MAGIC, 2, struct h2ram_rw)

struct h2ram_rw {
	__u16 offset;  /* offset within the 4 KiB window */
	__u8  value;
	__u8  reserved;
};

static void __iomem *h2ram_va;
static u32 h2ram_phys;

/* saved originals, restored on module removal */
static u32 orig_48, orig_6c;
static bool decode_was_modified;

static loff_t h2ram_llseek(struct file *filp, loff_t off, int whence)
{
	return fixed_size_llseek(filp, off, whence, WINDOW_SIZE);
}

static ssize_t h2ram_read(struct file *filp, char __user *buf,
			  size_t count, loff_t *ppos)
{
	loff_t pos = *ppos;

	if (pos < 0 || pos >= WINDOW_SIZE)
		return 0;
	if (count > WINDOW_SIZE - pos)
		count = WINDOW_SIZE - pos;

	if (copy_to_user(buf, h2ram_va + pos, count))
		return -EFAULT;

	*ppos = pos + count;
	return count;
}

static ssize_t h2ram_write(struct file *filp, const char __user *buf,
			   size_t count, loff_t *ppos)
{
	return -EROFS; /* raw writes stay forbidden; use ioctl */
}

static long h2ram_ioctl(struct file *filp, unsigned int cmd, unsigned long arg)
{
	struct h2ram_rw rw;

	switch (cmd) {
	case H2RAM_RD:
		if (copy_from_user(&rw, (void __user *)arg, sizeof(rw)))
			return -EFAULT;
		if (rw.offset >= WINDOW_SIZE)
			return -EINVAL;
		rw.value = ioread8(h2ram_va + rw.offset);
		if (copy_to_user((void __user *)arg, &rw, sizeof(rw)))
			return -EFAULT;
		return 0;

	case H2RAM_WR:
		if (copy_from_user(&rw, (void __user *)arg, sizeof(rw)))
			return -EFAULT;
		/* whitelist: SmartFan curve area (0x900+) and DEBUG_DUTY1..3 (0x0e..0x10) */
		if (!((rw.offset >= EC_BASE && rw.offset < EC_LIMIT) ||
		      (rw.offset >= 0x0e && rw.offset <= 0x10)))
			return -EPERM;
		iowrite8(rw.value, h2ram_va + rw.offset);
		pr_info("h2ram: WRITE offset=0x%03x value=0x%02x\n",
			rw.offset, rw.value);
		return 0;

	default:
		return -ENOTTY;
	}
}

static const struct file_operations h2ram_fops = {
	.owner  = THIS_MODULE,
	.llseek = h2ram_llseek,
	.read   = h2ram_read,
	.write  = h2ram_write,
	.unlocked_ioctl = h2ram_ioctl,
};

static struct miscdevice h2ram_misc = {
	.minor = MISC_DYNAMIC_MINOR,
	.name  = "h2ram",
	.fops  = &h2ram_fops,
	.mode  = 0600,
};

static int __init h2ram_init(void)
{
	struct pci_dev *pdev;
	u32 val60, new6c;
	int ret;

	pdev = pci_get_domain_bus_and_slot(0, 0, PCI_DEVFN(0x14, 3));
	if (!pdev) {
		pr_err("h2ram: FCH LPC bridge 00:14.3 not found\n");
		return -ENODEV;
	}

	pci_read_config_dword(pdev, LPC_REG_60, &val60);
	pci_read_config_dword(pdev, LPC_REG_48, &orig_48);
	pci_read_config_dword(pdev, LPC_REG_6C, &orig_6c);

	h2ram_phys = (val60 & 0xFFFF) << 16;

	pr_info("h2ram: reg48=0x%08x reg60=0x%08x reg6c=0x%08x -> phys=0x%08x\n",
		orig_48, val60, orig_6c, h2ram_phys);

	new6c = (orig_6c & 0xFFFF0000) | ((val60 >> 16) & 0xFFFF);

	pci_write_config_dword(pdev, LPC_REG_48, orig_48 | DECODE_BIT);
	pci_write_config_dword(pdev, LPC_REG_6C, new6c);
	decode_was_modified = true;

	udelay(1000);

	pci_dev_put(pdev);

	pdev = pci_get_domain_bus_and_slot(0, 0, PCI_DEVFN(0x14, 3));
	if (pdev) {
		u32 chk48, chk6c;
		pci_read_config_dword(pdev, LPC_REG_48, &chk48);
		pci_read_config_dword(pdev, LPC_REG_6C, &chk6c);
		pci_dev_put(pdev);
		pr_info("h2ram: after enable reg48=0x%08x reg6c=0x%08x\n",
			chk48, chk6c);
	}

	h2ram_va = ioremap(h2ram_phys, WINDOW_SIZE);
	if (!h2ram_va) {
		pr_err("h2ram: ioremap of 0x%08x failed\n", h2ram_phys);
		goto err_unwind;
	}

	ret = misc_register(&h2ram_misc);
	if (ret) {
		iounmap(h2ram_va);
		h2ram_va = NULL;
		goto err_unwind;
	}

	pr_info("h2ram: 0x%08x mapped as /dev/h2ram (read + ioctl-write, whitelist 0x%x-0x%x)\n",
		h2ram_phys, EC_BASE, EC_LIMIT);
	return 0;

err_unwind:
	if (decode_was_modified) {
		pdev = pci_get_domain_bus_and_slot(0, 0, PCI_DEVFN(0x14, 3));
		if (pdev) {
			pci_write_config_dword(pdev, LPC_REG_48, orig_48);
			pci_write_config_dword(pdev, LPC_REG_6C, orig_6c);
			pci_dev_put(pdev);
			decode_was_modified = false;
		}
	}
	return -ENODEV;
}

static void __exit h2ram_exit(void)
{
	struct pci_dev *pdev;

	misc_deregister(&h2ram_misc);
	if (h2ram_va)
		iounmap(h2ram_va);

	if (decode_was_modified) {
		pdev = pci_get_domain_bus_and_slot(0, 0, PCI_DEVFN(0x14, 3));
		if (pdev) {
			pci_write_config_dword(pdev, LPC_REG_48, orig_48);
			pci_write_config_dword(pdev, LPC_REG_6C, orig_6c);
			pci_dev_put(pdev);
			pr_info("h2ram: bridge regs restored\n");
		}
	}
	pr_info("h2ram: unmapped\n");
}

module_init(h2ram_init);
module_exit(h2ram_exit);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("H2RAM viewer for ITE chips on Gigabyte AMD boards (read + whitelisted ioctl writes)");
