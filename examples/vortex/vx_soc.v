// Self-contained Vortex GPU SoC: the unmodified `Vortex` top (1 cluster, 1 core,
// 1 warp x 1 thread, RV32I + the Vortex GPU instructions, no caches, 4-byte memory
// block = a 32-bit word bus; flags in vortex.cfg) + a host sequencer + memory.
// Inputs: clk, resetn. Nothing else is driven from outside.
//
//   host   per launch: the DCR writes of vx_soc_host.vh (startup PC, kernel
//          entry, argument pointer, grid, block, warp step, cluster), a `start`
//          pulse, wait for `busy` to rise and fall (as sim/rtlsim does), then
//          read the result buffer back word by word on RAM port 2:
//          out <= word, nout <= nout + 1, sum <= sum + word.
//          After the last launch: done = 1, pass = (sum == CHECK).
//   0x8000_0000  ROM 256 x 32 ($readmemh -> $mem_v2 -> ROM macro): code, kernel
//                arguments, input tables. One read per two cycles.
//   0x9000_0000  RAM 32 x 32, 2R1W (-> register-file macro): port 1 = GPU
//                loads, port 2 = host read-back, write = GPU stores (whole
//                words only; byte enables are ignored).
// Vortex memory bus: request valid/ready (rw, word address, data, byteen, tag),
// read response valid/ready (data, tag echoed); writes are not answered.
module vx_soc(input clk, input resetn,
              output reg [31:0] out, output reg [7:0] nout,
              output busy, output reg done, output reg pass);
`include "vx_soc_host.vh"

  // reset from a flop, so it is a register path and not a chip-wide input path
  reg rst;
  always @(posedge clk) rst <= !resetn;

  // ---------------- Vortex
  wire        mreq_valid, mreq_rw, mrsp_ready;
  wire [3:0]  mreq_byteen;
  wire [29:0] mreq_addr;
  wire [31:0] mreq_data;
  wire [5:0]  mreq_tag;
  wire        mreq_ready, mrsp_valid;
  wire [31:0] mrsp_data;
  reg         dcr_valid, start;
  reg [11:0]  dcr_addr;
  reg [31:0]  dcr_data;
  wire        dcr_rsp_valid, cp_req_ready, cp_rsp_valid;
  wire [31:0] dcr_rsp_data, cp_rsp_data;
  wire [3:0]  cp_rsp_tag;
  reg [5:0]   tag_q;                       // tag of the read being answered

  Vortex gpu (
    .clk(clk), .reset(rst),
    .mem_req_valid(mreq_valid), .mem_req_rw(mreq_rw), .mem_req_byteen(mreq_byteen),
    .mem_req_addr(mreq_addr), .mem_req_data(mreq_data), .mem_req_tag(mreq_tag),
    .mem_req_ready(mreq_ready),
    .mem_rsp_valid(mrsp_valid), .mem_rsp_data(mrsp_data), .mem_rsp_tag(tag_q),
    .mem_rsp_ready(mrsp_ready),
    .dcr_req_valid(dcr_valid), .dcr_req_rw(1'b1), .dcr_req_addr(dcr_addr), .dcr_req_data(dcr_data),
    .dcr_rsp_valid(dcr_rsp_valid), .dcr_rsp_data(dcr_rsp_data),
    // command-processor DMA port: unused in this configuration
    .cp_mem_req_valid(1'b0), .cp_mem_req_rw(1'b0), .cp_mem_req_noalloc(1'b0),
    .cp_mem_req_addr(30'd0), .cp_mem_req_data(32'd0), .cp_mem_req_byteen(4'd0),
    .cp_mem_req_tag(4'd0), .cp_mem_req_ready(cp_req_ready),
    .cp_mem_rsp_valid(cp_rsp_valid), .cp_mem_rsp_data(cp_rsp_data), .cp_mem_rsp_tag(cp_rsp_tag),
    .cp_mem_rsp_ready(1'b1),
    .start(start), .busy(busy));

  // ---------------- memory
  reg        rsp_pending, sel_ram_q;
  reg [7:0]  addr_q;
  reg [4:0]  scan;
  wire       req_fire = mreq_valid && !rsp_pending;
  wire       is_ram = mreq_addr[26];                       // byte address bit 28
  // the read address holds while a response waits (both memories read every edge)
  wire [7:0] bus_a = rsp_pending ? addr_q : mreq_addr[7:0];

  reg [31:0] rom [0:255];
  reg [31:0] rom_q;
  initial $readmemh("vx_soc.hex", rom);
  always @(posedge clk) rom_q <= rom[bus_a];

  wire [31:0] ram_q1, ram_q2;
  vx_ram ram (.clk(clk), .we(req_fire && mreq_rw && is_ram), .wa(mreq_addr[4:0]), .wd(mreq_data),
              .ra1(bus_a[4:0]), .rd1(ram_q1), .ra2(scan), .rd2(ram_q2));

  always @(posedge clk)
    if (rst) rsp_pending <= 1'b0;
    else if (req_fire && !mreq_rw) rsp_pending <= 1'b1;
    else if (mrsp_ready) rsp_pending <= 1'b0;
  always @(posedge clk)
    if (req_fire) begin
      tag_q <= mreq_tag;
      sel_ram_q <= is_ram;
      addr_q <= mreq_addr[7:0];
    end
  assign mreq_ready = !rsp_pending;
  assign mrsp_valid = rsp_pending;
  assign mrsp_data = sel_ram_q ? ram_q1 : rom_q;

  // ---------------- host sequencer
  localparam S_RST = 3'd0, S_DCR = 3'd1, S_GAP = 3'd2, S_WAIT = 3'd3, S_RUN = 3'd4,
             S_SCAN = 3'd5, S_NEXT = 3'd6, S_DONE = 3'd7;
  reg [2:0]  st;
  reg [4:0]  k;
  reg        launch, scan_v;
  reg [31:0] sum;
  wire [43:0] ent = dcr_tab(k);
  always @(posedge clk)
    if (rst) begin
      st <= S_RST; k <= 5'd0; launch <= 1'b0; scan <= 5'd0; scan_v <= 1'b0; sum <= 32'd0;
      out <= 32'd0; nout <= 8'd0; done <= 1'b0; pass <= 1'b0;
      dcr_valid <= 1'b0; dcr_addr <= 12'd0; dcr_data <= 32'd0; start <= 1'b0;
    end else begin
      dcr_valid <= 1'b0;
      start <= 1'b0;
      scan_v <= 1'b0;
      case (st)
        S_RST: begin                      // let the reset relays settle
          k <= k + 5'd1;
          if (k == 5'd15) begin st <= S_DCR; k <= launch ? NDCR1 : 5'd0; end
        end
        S_DCR: begin                      // one DCR write per cycle
          dcr_valid <= 1'b1;
          dcr_addr <= ent[43:32];
          dcr_data <= ent[31:0];
          k <= k + 5'd1;
          if (k == (launch ? NDCR - 1 : NDCR1 - 1)) begin st <= S_GAP; k <= 5'd0; end
        end
        S_GAP: begin                      // DCRs land and busy (raised by the writes) falls, then start
          k <= k + 5'd1;
          if (k == 5'd7) begin start <= 1'b1; st <= S_WAIT; end
        end
        S_WAIT: if (busy) st <= S_RUN;
        S_RUN: if (!busy) begin st <= S_SCAN; scan <= 5'd0; end
        S_SCAN: begin                     // RAM port 2: address now, word next cycle
          scan_v <= 1'b1;
          scan <= scan + 5'd1;
          if (scan == (launch ? NSCAN2 - 1 : NSCAN1 - 1)) st <= S_NEXT;
        end
        S_NEXT: if (!scan_v) begin
          if (launch) st <= S_DONE;
          else begin launch <= 1'b1; st <= S_RST; k <= 5'd0; end
        end
        S_DONE: begin done <= 1'b1; pass <= (sum == CHECK); end
      endcase
      if (scan_v) begin
        out <= ram_q2;
        nout <= nout + 8'd1;
        sum <= sum + ram_q2;
      end
    end
endmodule

// 2R1W synchronous RAM, write-first on both read ports (the register-file
// macro's behaviour; the template of examples/rom/sa_dma.v sd_rf). No reset,
// no initial contents.
module vx_ram (input clk, input we, input [4:0] wa, input [31:0] wd,
               input [4:0] ra1, output reg [31:0] rd1,
               input [4:0] ra2, output reg [31:0] rd2);
  reg [31:0] m [0:31];
  always @(posedge clk) begin
    if (we) m[wa] <= wd;
    rd1 <= (we && wa == ra1) ? wd : m[ra1];
    rd2 <= (we && wa == ra2) ? wd : m[ra2];
  end
endmodule
